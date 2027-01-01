use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) use wefton_contracts::runtime_list::BINARY_NOT_SUPPLIED as NOT_SUPPLIED;
use wefton_contracts::runtime_list::BINARY_UNREADABLE;
use wefton_contracts::runtime_list::HELPER_UNVERIFIED;
use wefton_contracts::runtime_list::admissions::LocalAdmission;
use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
use wefton_contracts::runtime_list::document::{CliBlock, EvidenceKind};
use wefton_contracts::runtime_list::policy::UpdatePolicy;
use wefton_contracts::runtime_list::protocol::check;
use wefton_contracts::runtime_list::resolve::{npm_platform_version, template_row};
use wefton_contracts::runtime_list::text::{
    TextArgs, candidate_reason_text, reason_text, sanitize_diagnostic, validated_version,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::LocalProbePort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_plugins::registry::n01_runtime_list_store::{
    read_admissions, read_update_policy, record_admission, write_update_policy,
};
use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};
use wefton_policy_rules::lead::may_lead_any;
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_transports::runtime_identity::{RuntimeIdentity, identity_from_resolved_with_digest};
use wefton_transports::session_rpc::ReviewedCodexIdentity;
use wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for;

use super::host_admission::{
    AdmissionContext, Admitted, AdmittedCandidate, CheckedClosure, MAX_MISMATCHES, admit,
    schema_dump, verify_signed_closure,
};
use super::host_pin;
use super::runtime_fetch::{
    LoadedList, NoFetch, RuntimeListInputs, load_explicit_list_readonly,
    load_trusted_list_from_disk, refresh_list_at, refresh_list_at_readonly,
};
use super::runtime_isolated::{
    BubblewrapRuntimeLaunch, IsolatedRuntimePort, LockedIsolatedLaunch, NoIsolatedLaunch,
    VERSION_TIMEOUT, VERSION_UNREADABLE, WindowsMxcRuntimeLaunch,
};

/// One runtime's probes with its install's shared lock: the bare launcher
/// is shared across runtimes, so each probe wraps it where the runtime is
/// known.
fn locked(ports: &AdmissionPorts, runtime: &str) -> std::sync::Arc<dyn IsolatedRuntimePort> {
    LockedIsolatedLaunch::wrap(
        ports.isolated.clone(),
        std::path::PathBuf::from(&ports.data_dir_identity),
        runtime.to_owned(),
    )
}

use super::runtime_staged::{StagedExpectation, StagedKind, policy_kind};
use super::startup_probe::{ProbeEvidence, publish_probe_row, verify_pinned};
use wefton_transports::xport_native_rpc::codex_contract::{
    AGY_PROTOCOL_ID, GROK_ACP_PROTOCOL_ID, MUSE_PROTOCOL_ID, PI_PROTOCOL_ID,
};

/// Retired 2026-12-01: setup/admission no longer offers this runtime, even if
/// a shipped registry row or a fetched admission list still lists it.
pub(crate) const RETIRED_RUNTIME_ID: &str = "cursor.cursor";

pub(crate) const ACTOR_REQUIRED: &str = "setup_actor_required";

const ACTOR_MESSAGE: &str = "setup --actor human:<name> is required to mark a runtime ready / 需要使用 setup --actor human:<name> 才能將執行階段標記為就緒";

const FLAG: &str = "--runtime-binary";

const CONFIRM_FLAG: &str = "--confirm-unsigned-runtime";

const RUNTIME_FLAG: &str = "--runtime";

const LIST_FILE_FLAG: &str = "--runtime-list-file";

const CANDIDATE_FLAG: &str = "--candidate-probe";

const VENDOR_EVIDENCE_FLAG: &str = "--vendor-evidence";

const UPDATES_FLAG: &str = "--unverified-updates";

pub struct HostProbePorts {
    pub probe: Arc<dyn LocalProbePort>,
    pub isolated: Arc<dyn IsolatedRuntimePort>,
    pub list: RuntimeListInputs,
    pub data_dir_identity: String,

    pub registry: Vec<RuntimeIdentity>,
    pub timeout: Duration,
}

pub(crate) struct AdmissionPorts {
    pub isolated: Arc<dyn IsolatedRuntimePort>,
    pub list: RuntimeListInputs,
    pub registry: Vec<RuntimeIdentity>,
    pub manifests: Option<Vec<JsonValue>>,
    pub data_dir_identity: String,
    pub timeout: Duration,
    pub windows_rules: bool,
    /// Set only by the maintenance installer: the version it wants. The
    /// probed version must equal it or admission is refused before
    /// anything is published, so a re-admitted copy can never downgrade
    /// the ready entry. The installer also records its own (system or
    /// human) actor instead of requiring a human per binary: the human
    /// authorized the maintenance action itself.
    pub expected_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct HostProbeResult {
    pub runtime: String,
    pub probed: bool,
    pub reason: Option<String>,
    pub field: Option<String>,
    pub evidence_ref: Option<String>,
    pub version: Option<String>,
    pub message: Option<String>,
    pub message_zh: Option<String>,
    pub admission: Option<&'static str>,
    pub list_source: Option<&'static str>,
    /// Why the runtime list in use is not the freshly verified one, for
    /// programs; people read the sentence on stderr.
    pub list_reason: Option<&'static str>,
    pub protocol_compatible: Option<bool>,
    pub protocol_mismatch: Vec<String>,
    pub binary_hash: Option<String>,
    pub closure_hashes: Vec<String>,
    pub ready: bool,
    pub candidate: bool,
    pub protocol_id: Option<String>,
    pub artifact_sha256: Option<String>,
}

include!("host_probe_output.rs");

#[derive(Debug, Default)]
pub(crate) struct HostProbeReport {
    pub results: Vec<HostProbeResult>,
    pub list: Option<LoadedList>,
    pub notices: Vec<String>,
    pub candidate: bool,
}

impl HostProbeReport {
    pub(crate) fn settle(&self, emit: &mut dyn FnMut(&str)) -> Option<i32> {
        self.settle_for_setup(None, false, emit)
    }

    /// A different admitted runtime cannot satisfy an explicit selection.
    /// A signed-in community runtime can satisfy setup without a vendor
    /// probe, but cannot clear a vendor probe refusal.
    pub(crate) fn settle_for_setup(
        &self,
        selected: Option<&str>,
        community_signed_in: bool,
        emit: &mut dyn FnMut(&str),
    ) -> Option<i32> {
        if self.candidate {
            let line = serde_json::json!({
                "front": "machine",
                "hostProbe": self.results.iter().map(HostProbeResult::json).collect::<Vec<_>>(),
                "outcome": "candidate",
                "exit": 0,
            });
            emit(&line.to_string());
            return Some(0);
        }
        let refused = |result: &HostProbeResult| {
            !result.probed && result.reason.as_deref() != Some(NOT_SUPPLIED)
        };
        let selected_refused = selected.is_some_and(|id| {
            self.results
                .iter()
                .any(|result| result.runtime == id && refused(result))
        });
        if !selected_refused
            && ((self.results.is_empty() && self.list.is_none())
                || self.results.iter().any(|result| result.probed))
        {
            return None;
        }
        let refused = self.results.iter().any(refused);
        if community_signed_in && !refused {
            return None;
        }
        let reason = if refused {
            "runtime_probe_refused"
        } else {
            "no_runtime_probed"
        };
        let line = serde_json::json!({
            "front": "machine",
            "hostProbe": self.results.iter().map(HostProbeResult::json).collect::<Vec<_>>(),
            "outcome": "missing_items",
            "exit": 3,
            "reasonCode": reason,
        });
        emit(&line.to_string());
        Some(3)
    }

    pub(crate) fn admission_json(&self) -> Option<String> {
        let rows: Vec<_> = self
            .results
            .iter()
            .filter(|result| result.probed)
            .map(HostProbeResult::json)
            .collect();
        (!rows.is_empty()).then(|| serde_json::Value::from(rows).to_string())
    }

    pub(crate) fn result_json_lines(&self) -> Vec<String> {
        self.results
            .iter()
            .map(|result| result.json().to_string())
            .collect()
    }

    pub(crate) fn stderr_lines(&self) -> Vec<String> {
        self.list
            .iter()
            .map(|list| list.human_line("setup"))
            .chain(self.notices.iter().cloned())
            .collect()
    }
}

fn invalid(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn split_runtime_binary(
    argv: &[String],
) -> Result<(Option<std::path::PathBuf>, Vec<String>), WeftonError> {
    let mut binary = None;
    let mut rest = Vec::new();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let value = match word.split_once('=') {
            Some((FLAG, value)) => value,
            _ if word == FLAG => words
                .next()
                .map(String::as_str)
                .ok_or_else(|| invalid(&format!("{FLAG} needs a value / {FLAG} 需要一個值")))?,
            _ => {
                rest.push(word.clone());
                continue;
            }
        };
        if value.is_empty() || binary.replace(std::path::PathBuf::from(value)).is_some() {
            return Err(invalid(&format!(
                "{FLAG} needs one non-empty value / {FLAG} 需要一個非空值"
            )));
        }
    }
    Ok((binary, rest))
}

pub(crate) fn split_confirm_unsigned(argv: Vec<String>) -> (bool, Vec<String>) {
    let confirm = argv.iter().any(|word| word == CONFIRM_FLAG);
    (
        confirm,
        argv.into_iter()
            .filter(|word| word != CONFIRM_FLAG)
            .collect(),
    )
}

pub(crate) fn split_candidate_probe(argv: Vec<String>) -> (bool, Vec<String>) {
    let candidate = argv.iter().any(|word| word == CANDIDATE_FLAG);
    (
        candidate,
        argv.into_iter()
            .filter(|word| word != CANDIDATE_FLAG)
            .collect(),
    )
}

pub(crate) fn split_runtime_filter(
    argv: &[String],
) -> Result<(Option<String>, Vec<String>), WeftonError> {
    let mut selected = None;
    let mut rest = Vec::new();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let value = match word.split_once('=') {
            Some((RUNTIME_FLAG, value)) => value,
            _ if word == RUNTIME_FLAG => words.next().map(String::as_str).ok_or_else(|| {
                invalid(&format!(
                    "{RUNTIME_FLAG} needs a value / {RUNTIME_FLAG} 需要一個值"
                ))
            })?,
            _ => {
                rest.push(word.clone());
                continue;
            }
        };
        if value.is_empty() || selected.replace(value.to_owned()).is_some() {
            return Err(invalid(&format!(
                "{RUNTIME_FLAG} needs one non-empty value / {RUNTIME_FLAG} 需要一個非空值"
            )));
        }
    }
    Ok((selected, rest))
}

pub(crate) fn split_list_file(
    argv: &[String],
) -> Result<(Option<std::path::PathBuf>, Vec<String>), WeftonError> {
    let mut file = None;
    let mut rest = Vec::new();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let value = match word.split_once('=') {
            Some((LIST_FILE_FLAG, value)) => value,
            _ if word == LIST_FILE_FLAG => words.next().map(String::as_str).ok_or_else(|| {
                invalid(&format!(
                    "{LIST_FILE_FLAG} needs a value / {LIST_FILE_FLAG} 需要一個值"
                ))
            })?,
            _ => {
                rest.push(word.clone());
                continue;
            }
        };
        if value.is_empty() || file.replace(std::path::PathBuf::from(value)).is_some() {
            return Err(invalid(&format!(
                "{LIST_FILE_FLAG} needs one non-empty value / {LIST_FILE_FLAG} 需要一個非空值"
            )));
        }
    }
    Ok((file, rest))
}

/// `--unverified-updates ask|auto`: how a runtime without vendor evidence
/// takes new versions. Needs `--runtime`, because the setting is per runtime.
pub(crate) fn split_update_setting(
    argv: &[String],
) -> Result<(Option<UpdatePolicy>, Vec<String>), WeftonError> {
    let mut setting = None;
    let mut rest = Vec::new();
    let mut words = argv.iter();
    let usage = || {
        invalid(&format!(
            "{UPDATES_FLAG} needs one value, ask or auto / {UPDATES_FLAG} 需要一個值：ask 或 auto"
        ))
    };
    while let Some(word) = words.next() {
        let value = match word.split_once('=') {
            Some((UPDATES_FLAG, value)) => value,
            _ if word == UPDATES_FLAG => words.next().map(String::as_str).ok_or_else(usage)?,
            _ => {
                rest.push(word.clone());
                continue;
            }
        };
        let parsed = UpdatePolicy::parse(value).ok_or_else(usage)?;
        if setting.replace(parsed).is_some() {
            return Err(usage());
        }
    }
    Ok((setting, rest))
}

pub(crate) fn split_vendor_evidence(
    argv: &[String],
) -> Result<(Option<std::path::PathBuf>, Vec<String>), WeftonError> {
    let mut dir = None;
    let mut rest = Vec::new();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let value = match word.split_once('=') {
            Some((VENDOR_EVIDENCE_FLAG, value)) => value,
            _ if word == VENDOR_EVIDENCE_FLAG => {
                words.next().map(String::as_str).ok_or_else(|| {
                    invalid(&format!(
                        "{VENDOR_EVIDENCE_FLAG} needs a value / {VENDOR_EVIDENCE_FLAG} 需要一個值"
                    ))
                })?
            }
            _ => {
                rest.push(word.clone());
                continue;
            }
        };
        if value.is_empty() || dir.replace(std::path::PathBuf::from(value)).is_some() {
            return Err(invalid(&format!(
                "{VENDOR_EVIDENCE_FLAG} needs one non-empty value / {VENDOR_EVIDENCE_FLAG} 需要一個非空值"
            )));
        }
    }
    Ok((dir, rest))
}

fn cleaned_token(token: &str) -> &str {
    let token = token.strip_prefix('v').unwrap_or(token);
    let token = token.trim_end_matches(['.', ',']);
    token
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(token)
}

/// A token that starts with digits.digits.digits; a suffix such as
/// `-R10562.1` is allowed, so fuller build tags still count.
fn is_version_token(token: &str) -> bool {
    let mut parts = token.split('.');
    let head = parts
        .next()
        .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    head && parts
        .next()
        .is_some_and(|part| part.chars().take_while(char::is_ascii_digit).count() > 0)
}

fn version_token(line: &str) -> Option<&str> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    // The version is the last version-shaped token: a trailing channel tag
    // such as `[unified]` must not win over it, and of two version shapes
    // the fuller (later) one is the build's own, as in the Muse line.
    if let Some(found) = tokens
        .iter()
        .rev()
        .map(|token| cleaned_token(token))
        .find(|token| is_version_token(token))
    {
        return Some(found);
    }
    tokens
        .last()
        .map(|token| cleaned_token(token))
        .filter(|token| {
            // Legacy fallback for lines with no version shape at all: the last
            // token, cleaned the same way, or nothing when it cleans to empty.
            !(token.is_empty() || *token == "v")
        })
}

/// pi answers `--version` from the `package.json` beside its executable,
/// which the executable-only probe sandbox cannot see (it answers `0.0.0`
/// alone). For the pi block, read the version from that helper instead:
/// the file is hash-pinned to the signed row, the same evidence the probe
/// snapshot carries. Returns `Ok(None)` for every other runtime.
pub(crate) fn pi_helper_version(
    candidate: &AdmittedCandidate,
    block: &CliBlock,
    os: &str,
    arch: &str,
) -> Result<Option<String>, String> {
    if block.runtime_id != "pi.pi" {
        return Ok(None);
    }
    let helper_missing = || HELPER_UNVERIFIED.to_owned();
    let (_, row) = block
        .row_by_hash(candidate.sha256(), os, arch)
        .map_err(|error| error.reason.to_owned())?
        .ok_or_else(helper_missing)?;
    let helper = row
        .helpers
        .iter()
        .find(|helper| helper.name == "package.json")
        .ok_or_else(helper_missing)?;
    let path = super::host_admission::helper_path(
        candidate.path(),
        &row.executable.relpath,
        &helper.relpath,
    )
    .ok_or_else(helper_missing)?;
    // Never waits on a pipe somebody put in its place.
    let file =
        super::host_pin::open_nonblocking(&path).map_err(|_| HELPER_UNVERIFIED.to_owned())?;
    if !file
        .metadata()
        .map_err(|_| HELPER_UNVERIFIED.to_owned())?
        .is_file()
    {
        return Err(HELPER_UNVERIFIED.to_owned());
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(65_537)
        .read_to_end(&mut bytes)
        .map_err(|_| HELPER_UNVERIFIED.to_owned())?;
    if bytes.len() > 65_536 {
        return Err(HELPER_UNVERIFIED.to_owned());
    }
    use sha2::Digest;
    let mut digest = sha2::Sha256::new();
    digest.update(&bytes);
    let hash: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if hash != helper.sha256 {
        return Err(HELPER_UNVERIFIED.to_owned());
    }
    let document: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| VERSION_UNREADABLE.to_owned())?;
    let version = document
        .get("version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| VERSION_UNREADABLE.to_owned())?;
    version_token(version)
        .map(str::to_owned)
        .ok_or_else(|| VERSION_UNREADABLE.to_owned())
        .map(Some)
}

/// A failed version read. `line` carries the sanitized first version
/// line when the probe ran but the line fit no rule, so the refusal can
/// show it; probe failures (timeout, unreadable) carry no line.
#[derive(Debug)]
pub(crate) struct VersionReadFailure {
    pub reason: String,
    pub line: Option<String>,
}

/// The strict version-line rule for a runtime: the
/// `launch.version.pattern` of its embedded ACP manifest when the
/// manifest marks the rule strict. Grok and Copilot are strict; the
/// other runtimes keep the legacy last-word token until their manifests
/// carry strict patterns.
fn strict_version_pattern(runtime: &str) -> Option<String> {
    let manifest = wefton_transports::acp_manifest::manifest_for(runtime)?;
    manifest
        .launch
        .version
        .strict
        .then(|| manifest.launch.version.pattern.clone())
}

pub(crate) fn read_version(
    data_dir: &std::path::Path,
    isolated: &dyn IsolatedRuntimePort,
    timeout: Duration,
    runtime: &str,
    candidate: &super::host_admission::AdmittedCandidate,
    untrusted_candidate: bool,
) -> Result<String, VersionReadFailure> {
    let failed = |reason: &str, line: Option<String>| VersionReadFailure {
        reason: reason.to_owned(),
        line,
    };
    // The version probe starts the installed program, so it runs with the
    // install's shared lock, like every entry. Callers pass the bare
    // launcher; wrapping twice would refuse itself.
    let isolated = super::runtime_isolated::LockedIsolatedLaunch::wrap_ref(
        isolated,
        data_dir.to_path_buf(),
        runtime.to_owned(),
    );
    let line = isolated
        .version_line(candidate, timeout)
        .map_err(|reason| failed(reason, None))?;
    // The strict rule reads every binary, listed or candidate: a
    // candidate's words are never shown, but its version is read by
    // the same rule, so a real Grok line yields its version instead
    // of the legacy last-word token. A line that fits no strict
    // rule refuses here either way; the candidate refusal carries
    // no words of the child at all.
    if let Some(pattern) = strict_version_pattern(runtime) {
        match wefton_transports::acp_manifest::extract_version(&pattern, &line) {
            Some(version) => return Ok(version),
            None if untrusted_candidate => {
                return Err(failed(
                    wefton_contracts::runtime_list::VERSION_LINE_UNMATCHED,
                    None,
                ));
            }
            None => {
                return Err(failed(
                    wefton_contracts::runtime_list::VERSION_LINE_UNMATCHED,
                    Some(sanitize_diagnostic(&line)),
                ));
            }
        }
    }
    version_token(&line)
        .map(str::to_owned)
        .ok_or_else(|| failed(VERSION_UNREADABLE, None))
}

#[cfg(test)]
thread_local! { static RT1_MANIFEST: std::cell::RefCell<Option<JsonValue>> = const { std::cell::RefCell::new(None) }; }

pub(crate) fn shipped_manifest(
    runtime: &str,
    injected: Option<&[JsonValue]>,
) -> Result<JsonValue, WeftonError> {
    #[cfg(test)]
    if runtime == "test.rt1"
        && let Some(manifest) = RT1_MANIFEST.with(|manifest| manifest.borrow().clone())
    {
        return Ok(manifest);
    }
    if let Some(manifests) = injected {
        return manifests
            .iter()
            .find(|manifest| match manifest {
                JsonValue::Object(fields) => matches!(
                    fields.get("metadata"),
                    Some(JsonValue::Object(meta))
                        if meta.get("id") == Some(&JsonValue::String(runtime.to_owned()))
                ),
                _ => false,
            })
            .cloned()
            .ok_or_else(|| invalid("the shipped registry has no manifest for the runtime"));
    }
    let registry = wefton_plugin_rules::manifest::load_embedded_runtime_registry()?;
    registry
        .runtimes
        .into_iter()
        .find(|manifest| match manifest {
            JsonValue::Object(fields) => matches!(
                fields.get("metadata"),
                Some(JsonValue::Object(meta))
                    if meta.get("id") == Some(&JsonValue::String(runtime.to_owned()))
            ),
            _ => false,
        })
        .ok_or_else(|| invalid("the shipped registry has no manifest for the runtime"))
}

#[cfg(test)]
fn manifest_missing_message() -> String {
    wefton_cli::ui_text::pick(
        "runtime manifest missing: the shipped registry has no manifest for this runtime, so it is not offered",
        "缺少執行階段資訊清單：隨附的註冊表沒有此執行階段的資訊清單，因此不會提供此執行階段",
    )
    .to_owned()
}

#[cfg(test)]
fn embedded_manifest(runtime: &str) -> Option<JsonValue> {
    shipped_manifest(runtime, None).ok()
}

fn mark_probed_ready(
    state: &dyn StatePorts,
    entry: &RuntimeIdentity,
    evidence: &ProbeEvidence,
    manifest: &JsonValue,
    actor: &str,
    data_dir_identity: &str,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(), Box<HostProbeResult>> {
    if !super::paid_models::runtime_allowed(&entry.runtime_id, consent) {
        return Err(Box::new(HostProbeResult::refused(
            &entry.runtime_id,
            super::paid_models::PI_CONSENT_REASON,
            Some("consent"),
        )));
    }
    let refused = |reason: &str, error: &WeftonError| {
        Box::new(
            HostProbeResult::refused(&entry.runtime_id, reason, Some("registry"))
                .with_message(&error.message),
        )
    };
    let path = evidence.binary_path.to_str().ok_or_else(|| {
        refused(
            "runtime_ready_failed",
            &invalid("the binary path is not text"),
        )
    })?;
    mark_ready(
        state.filesystem(),
        &ReadyRuntime {
            id: &entry.runtime_id,
            plugin_version: &entry.runtime_version,
            binary_path: path,
            digest: &entry.binary_hash,
            manifest,
            actor,
            tested_at: evidence.observed_at,
            data_dir_identity,
            schema_hash: Some(evidence.schema_hash.as_str()),
            source_path: evidence
                .source_path
                .as_deref()
                .and_then(|path| path.to_str()),
            outside_sandbox: wefton_cli::cli_context::outside_sandbox(),
        },
    )
    .map_err(|error| refused("runtime_ready_failed", &error))
}

pub(crate) enum AdmittedFailure {
    Publish(WeftonError),
    Refused(Box<HostProbeResult>),
}

pub(crate) struct AdmittedProbe;

impl AdmittedProbe {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn publish_and_mark_ready(
        state: &dyn StatePorts,
        entry: &RuntimeIdentity,
        evidence: &ProbeEvidence,
        manifest: &JsonValue,
        actor: &str,
        data_dir_identity: &str,
        admission_record: Option<LocalAdmission>,
        consent: Option<super::paid_models::PaidConsent>,
    ) -> Result<(), AdmittedFailure> {
        if !super::paid_models::runtime_allowed(&entry.runtime_id, consent) {
            return Err(AdmittedFailure::Refused(Box::new(
                HostProbeResult::refused(
                    &entry.runtime_id,
                    super::paid_models::PI_CONSENT_REASON,
                    Some("consent"),
                )
                .with_message(super::paid_models::PI_CONSENT_MESSAGE),
            )));
        }
        let unregistered = |error: WeftonError| {
            AdmittedFailure::Refused(Box::new(
                HostProbeResult::refused(
                    &entry.runtime_id,
                    "runtime_ready_failed",
                    Some("registry"),
                )
                .with_message(&error.message),
            ))
        };
        // Held until the mark and, on failure, its rollback are written.
        let _registry = wefton_plugins::registry::n01_runtime_ready::lock_registry(state)
            .map_err(unregistered)?;
        let snapshot =
            wefton_plugins::registry::n01_registry_file::snapshot_entries(state.filesystem())
                .map_err(unregistered)?;
        publish_probe_row(state.store(), evidence).map_err(AdmittedFailure::Publish)?;
        if let Err(refused) = mark_probed_ready(
            state,
            entry,
            evidence,
            manifest,
            actor,
            data_dir_identity,
            consent,
        ) {
            let _ = state
                .store()
                .delete("runtime-probes", &evidence.evidence_ref, None);
            return Err(AdmittedFailure::Refused(refused));
        }
        if let Some(record) = admission_record
            && let Err(error) = record_admission(state.filesystem(), record)
        {
            let _ = state
                .store()
                .delete("runtime-probes", &evidence.evidence_ref, None);
            let _ = wefton_plugins::registry::n01_registry_file::restore_entry(
                state.filesystem(),
                &snapshot,
                &entry.runtime_id,
            );
            return Err(AdmittedFailure::Refused(Box::new(
                HostProbeResult::refused(
                    &entry.runtime_id,
                    "runtime_ready_failed",
                    Some("admission"),
                )
                .with_message(&error.message),
            )));
        }
        Ok(())
    }
}

struct ProbeRun<'a> {
    state: &'a dyn StatePorts,
    clock: &'a dyn ClockPort,
    list: &'a LoadedList,
    records: &'a [LocalAdmission],
    confirm_unsigned: bool,
    actor: &'a str,
    manifests: Option<&'a [JsonValue]>,
    data_dir_identity: &'a str,
    fetched: Option<&'a super::host_admission::FetchedCopy>,
    expected_version: Option<&'a str>,
}

fn admitted_result(
    run: &ProbeRun<'_>,
    admitted: &Admitted,
    identity: &ReviewedCodexIdentity,
    evidence: ProbeEvidence,
    notices: &mut Vec<String>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeResult, WeftonError> {
    let entry = RuntimeIdentity::from(identity);
    let manifest = match shipped_manifest(&entry.runtime_id, run.manifests) {
        Ok(manifest) => manifest,
        Err(error) => {
            return Ok(*Box::new(
                HostProbeResult::refused(
                    &entry.runtime_id,
                    "runtime_manifest_missing",
                    Some("registry"),
                )
                .with_message(&error.message),
            ));
        }
    };
    if let Err(error) =
        wefton_plugins::registry::n01_registry_file::inventory(run.state.filesystem())
    {
        return Ok(*Box::new(
            HostProbeResult::refused(&entry.runtime_id, "runtime_ready_failed", Some("registry"))
                .with_message(&error.message),
        ));
    }
    match AdmittedProbe::publish_and_mark_ready(
        run.state,
        &entry,
        &evidence,
        &manifest,
        run.actor,
        run.data_dir_identity,
        admitted.record.clone(),
        consent,
    ) {
        Ok(()) => {}
        Err(AdmittedFailure::Publish(error)) => return Err(error),
        Err(AdmittedFailure::Refused(refused)) => return Ok(*refused),
    }
    let (message, message_zh) = match &admitted.notice {
        Some((_, en, zh)) => {
            notices.push(format!("setup: {en} / {zh}"));
            (Some(en.clone()), Some(zh.clone()))
        }
        None => (None, None),
    };
    Ok(HostProbeResult {
        runtime: identity.runtime_id.to_owned(),
        probed: true,
        evidence_ref: Some(evidence.evidence_ref.clone()),
        version: Some(evidence.version.clone()),
        message,
        message_zh,
        admission: Some(admitted.identity.admission.as_str()),
        protocol_compatible: admitted.protocol_compatible,
        binary_hash: Some(evidence.binary_hash.clone()),
        closure_hashes: admitted
            .identity
            .helpers
            .iter()
            .map(|helper| helper.sha256.clone())
            .collect(),
        ready: true,
        ..Default::default()
    })
}

pub(crate) fn catalog_agreement(
    block: &CliBlock,
    signed_hash: &str,
    os: &str,
    arch: &str,
) -> Result<(), (&'static str, &'static str)> {
    // Catalog companions are the Linux guest closure (bwrap, Linux hashes); other OS rows keep their own signed helpers.
    if os != "linux" {
        return Ok(());
    }
    let Ok(catalog) = wefton_environment_rules::native_catalog::native_catalog() else {
        return Ok(());
    };
    let Some(profile) = catalog.profiles.iter().find(|profile| {
        matches!(profile, JsonValue::Object(row) if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == &block.runtime_id))
    }) else {
        return Ok(());
    };
    let JsonValue::Object(row) = profile else {
        return Ok(());
    };
    let Some(JsonValue::Array(companions)) = row.get("companions") else {
        return Ok(());
    };
    if companions.is_empty() {
        return Ok(());
    }
    let signed = match block.row_by_hash(signed_hash, os, arch) {
        Ok(Some((_, signed))) => signed,
        Ok(None) => return Ok(()),
        Err(error) => {
            return Err((error.reason, "catalog"));
        }
    };
    for companion in companions {
        let JsonValue::Object(entry) = companion else {
            continue;
        };
        let Some(JsonValue::String(name)) = entry.get("name") else {
            continue;
        };
        let leaf = name.rsplit('/').next().unwrap_or(name);
        let present = signed.helpers.iter().any(|helper| {
            helper.name == *name
                || helper.name == leaf
                || helper.relpath.trim_end_matches(".exe") == name.trim_end_matches(".exe")
        });
        if !present {
            return Err((wefton_contracts::runtime_list::HELPER_UNVERIFIED, "catalog"));
        }
    }
    Ok(())
}

fn verify_muse_native(
    clock: &dyn ClockPort,
    runtime: &str,
    binary: &Path,
    pinned_hash: &str,
    version: &str,
    schema_hash: Option<String>,
) -> Result<(ProbeEvidence, InsertRecord), WeftonError> {
    super::startup_probe::verify_muse_pinned(
        clock,
        runtime,
        binary,
        pinned_hash,
        version,
        schema_hash,
    )
}

/// Whether a kept admission record still holds for these exact bytes: the
/// same find as admission's kept-record branch, minus the reported version
/// (not read yet). Only a record whose evidence still holds lets a
/// checksum-only file past the never-run gate; admission re-checks the
/// version before it admits anything.
fn kept_fetch_record_holds(
    ports: &AdmissionPorts,
    run: &ProbeRun<'_>,
    block: &CliBlock,
    runtime: &str,
    hash: &str,
    os: &str,
    arch: &str,
) -> bool {
    let policy = run.list.merged.policy(runtime);
    run.records.iter().any(|record| {
        record.is_for(runtime, os, arch, hash)
            && record.data_dir_identity == ports.data_dir_identity
            && record.machine_id.as_deref() == ports.list.machine_id.as_deref()
            && ports.list.machine_id.is_some()
            && wefton_contracts::runtime_list::resolve::record_evidence_holds(block, policy, record)
    })
}

/// A host sign-in and a work probe accept exactly the same signed
/// executable and companions. The caller keeps the pin through launch.
pub(crate) struct ReviewedProgram {
    pub(crate) version: String,
    closure: CheckedClosure,
}

impl ReviewedProgram {
    #[cfg(target_os = "linux")]
    pub(crate) fn unchanged(&self) -> bool {
        self.closure.recheck().is_ok()
    }
}

pub(crate) fn reviewed_program(
    list: &LoadedList,
    now: std::time::SystemTime,
    target: &wefton_contracts::runtime_list::resolve::Target<'_>,
    pin: &host_pin::PinnedBinary,
    registered: Option<&wefton_contracts::runtime_list::resolve::ResolvedIdentity>,
    deadline: Option<Instant>,
) -> Result<ReviewedProgram, wefton_contracts::runtime_list::resolve::Refusal> {
    use wefton_contracts::runtime_list::resolve::{Refusal, resolve_launch};
    let document = list.current(now)?;
    // Registration is resolved from this same document by the work resolver.
    // No local record can authorize a different file or a different runtime.
    let resolved;
    let identity = if let Some(identity) = registered {
        if identity.runtime_id != target.runtime_id
            || identity.executable_sha256 != pin.hash()
            || !identity.evidence_verifiable
        {
            return Err(Refusal::new(
                wefton_contracts::runtime_list::LAUNCH_UNVERIFIED,
                "binary_hash",
            ));
        }
        identity
    } else {
        resolved = resolve_launch(
            document,
            &[],
            &[],
            "",
            None,
            target,
            pin.hash(),
            &|protocol| protocol_contract_for(protocol).is_some(),
        )?;
        &resolved
    };
    let block = document.block(target.runtime_id).expect("resolved block");
    if (block.runtime_id == "google.agy") != (block.protocol_id == AGY_PROTOCOL_ID) {
        return Err(Refusal::new(
            wefton_contracts::runtime_list::SCHEMA_UNREVIEWED,
            "protocol_id",
        ));
    }
    catalog_agreement(block, pin.hash(), target.os, target.arch)
        .map_err(|(reason, field)| Refusal::new(reason, field))?;
    let closure = super::host_admission::verify_helpers(
        pin.path(),
        &identity.executable_relpath,
        &identity.helpers,
        deadline,
    )
    .map_err(|error| Refusal::new(error.reason, error.field))?;
    Ok(ReviewedProgram {
        version: identity.version.clone(),
        closure,
    })
}

fn probe_one_listed(
    ports: &AdmissionPorts,
    run: &ProbeRun<'_>,
    block: &CliBlock,
    binary: &Path,
    notices: &mut Vec<String>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeResult, WeftonError> {
    let runtime = block.runtime_id.as_str();
    if !super::paid_models::runtime_allowed(runtime, consent) {
        return Ok(
            HostProbeResult::refused(runtime, super::paid_models::PI_CONSENT_REASON, None)
                .with_message(super::paid_models::PI_CONSENT_MESSAGE),
        );
    }
    let isolated = locked(ports, runtime);
    let listed = |mut result: HostProbeResult| {
        result.list_source = Some(run.list.source.as_str());
        result
    };
    let refused_binary = |reason: &str, field: &str| {
        Ok(listed(
            HostProbeResult::refused(runtime, reason, Some(field)).with_text(&TextArgs {
                runtime_id: runtime,
                ..Default::default()
            }),
        ))
    };
    if let Err(error) = run.list.current(run.clock.now()) {
        return refused_binary(error.reason, &error.field);
    }
    // A linked program resolves first; the pin, hash and version
    // below judge the real file. A dangling link has no real file.
    let judged = match host_pin::resolve_link(binary) {
        Some(path) => path,
        None => return refused_binary(BINARY_UNREADABLE, "binary"),
    };
    let binary = judged.as_path();
    let pinned = match host_pin::pin(binary) {
        Ok(pinned) => pinned,
        Err(reason) => {
            let mut result = refused_binary(reason, "binary")?;
            if reason == host_pin::WINDOWS {
                result = result.with_text(&TextArgs {
                    runtime_id: runtime,
                    detail: &binary.to_string_lossy(),
                    ..Default::default()
                });
            }
            return Ok(result);
        }
    };
    let (os, arch) = (ports.list.os, ports.list.arch);

    let signed_row = match block.row_by_hash(pinned.hash(), os, arch) {
        Ok(row) => row.is_some(),
        Err(error) => return refused_binary(error.reason, "vendor_evidence"),
    };
    // A runtime whose trust policy the client can check is verified against
    // the vendor's signed package before anything runs.
    let pre_refused = |refusal: super::host_admission::Refused| {
        Ok(listed(
            HostProbeResult::refused(runtime, refusal.reason, Some(&refusal.field)).with_text(
                &TextArgs {
                    runtime_id: runtime,
                    sha256: pinned.hash(),
                    helper: &refusal.field,
                    detail: &refusal.field,
                    min_version: &block.min_version,
                    ..Default::default()
                },
            ),
        ))
    };
    // A file that is neither a signed-list file nor laid out as the vendor's
    // package, or a release the list names with another file, is refused;
    // the checks below that run nothing may still give a more precise reason
    // first. An install without a readable version file is refused at once,
    // naming the file. Nothing runs in any of these cases.
    let mut unnamed_release = None;
    let (pre_verified, pre_closure) = if signed_row {
        (None, None)
    } else {
        match pre_verify(ports, run, block, pinned.path(), pinned.hash()) {
            Some(Ok((pre, closure))) => (Some(pre), Some(closure)),
            Some(Err(refusal))
                if refusal.reason == wefton_contracts::runtime_list::LAUNCH_UNVERIFIED =>
            {
                unnamed_release = Some(refusal);
                (None, None)
            }
            Some(Err(refusal)) => return pre_refused(refusal),
            None => (None, None),
        }
    };
    if pre_verified.is_none()
        && wefton_contracts::runtime_list::merge::is_policy_only(&run.list.merged, block)
    {
        // Only the vendor's signature can admit a runtime the list offers
        // through its policy alone; say what stopped that check.
        if let Some(refusal) = unnamed_release {
            return pre_refused(refusal);
        }
        return refused_binary("selected_launch_unverified", "binary_hash");
    }
    if let Some(entry) = ports.registry.iter().find(|entry| {
        entry.runtime_id == runtime
            && entry.os == std::env::consts::OS
            && entry.arch == std::env::consts::ARCH
    }) && pre_verified.is_none()
        && pinned.hash() != entry.binary_hash
        && !signed_row
        && !run
            .records
            .iter()
            .any(|record| record.runtime_id == runtime && record.executable_sha256 == pinned.hash())
    {
        return refused_binary("selected_launch_unverified", "binary_hash");
    }
    if runtime == "google.agy" || block.protocol_id == AGY_PROTOCOL_ID {
        if runtime != "google.agy" || block.protocol_id != AGY_PROTOCOL_ID || os != "linux" {
            return refused_binary("runtime_schema_unreviewed", "protocol_id");
        }
        if !signed_row {
            return refused_binary("selected_launch_unverified", "binary_hash");
        }
    }
    if !signed_row
        && run
            .list
            .merged
            .policy(runtime)
            .is_some_and(|policy| policy.checksum_only() && policy.platform(os, arch).is_some())
        && run.fetched.is_none_or(|fetched| fetched.runtime != runtime)
        && !kept_fetch_record_holds(ports, run, block, runtime, pinned.hash(), os, arch)
    {
        // Checksums alone prove nothing about who built a file: without a
        // signed row or signed release evidence the file is never run. A
        // copy setup fetched itself in this same run is the exception, as is
        // a kept record that still holds for these exact bytes: the fetch
        // verified the bytes, and admission still binds the record to the
        // version the signed row names. A policy that covers another
        // platform only stays silent here, so the platform arms below
        // say what is missing.
        return Ok(listed(
            HostProbeResult::refused(
                runtime,
                wefton_contracts::runtime_list::RELEASE_EVIDENCE_PENDING,
                Some("vendor_evidence"),
            )
            .with_text(&TextArgs {
                runtime_id: runtime,
                sha256: pinned.hash(),
                ..Default::default()
            }),
        ));
    }
    if let Some(refusal) = unnamed_release {
        return pre_refused(refusal);
    }
    let review = if signed_row {
        let target = wefton_contracts::runtime_list::resolve::Target {
            runtime_id: runtime,
            os,
            arch,
        };
        match reviewed_program(run.list, run.clock.now(), &target, &pinned, None, None) {
            Ok(program) => Some(program),
            Err(error) => {
                return pre_refused(super::host_admission::Refused::new(
                    error.reason,
                    error.field,
                ));
            }
        }
    } else {
        None
    };
    if review.is_none() && os == "windows" && pre_verified.is_none() {
        // Windows runs nothing that neither a signed row nor the vendor's
        // signed package vouches for. When the block carries no reviewed row
        // or trust policy for this platform, say that directly.
        let has_platform_row = block.versions.iter().any(|version| {
            version
                .platforms
                .iter()
                .any(|row| row.os == os && row.arch == arch)
        }) || run.list.merged.policy_platform(runtime, os, arch).is_some();
        if !has_platform_row {
            return Ok(listed(
                HostProbeResult::refused(
                    runtime,
                    wefton_contracts::runtime_list::PLATFORM_UNREVIEWED,
                    Some("platform"),
                )
                .with_text(&TextArgs {
                    runtime_id: runtime,
                    ..Default::default()
                }),
            ));
        }
        return refused_binary("selected_launch_unverified", "binary_hash");
    }
    // Every probe rechecks the executable and the files verified with it,
    // through the handles held since verification, right before it runs.
    // The vendor-package closure already holds the executable.
    let (signed_version, closure_pins) = review.map(|r| (r.version, r.closure)).unzip();
    let closure = match CheckedClosure::bind_executable(
        pre_closure.or(closure_pins),
        pinned.path(),
        pinned.hash(),
    ) {
        Ok(closure) => closure,
        Err(refusal) => return refused_binary(refusal.reason, refusal.field.as_str()),
    };
    // On Linux a package verified against the vendor's signed package runs
    // only from wefton's private, read-only copy of it: every probe and
    // launch rehashes that copy and the sandbox binds it, never the vendor
    // folder (threat model in `runtime_snapshot`).
    #[cfg(target_os = "linux")]
    let snapshot = match (&pre_verified, run.list.merged.policy(runtime)) {
        (Some(_), Some(policy)) if os == "linux" => {
            let Some(platform) = policy.platform(os, arch) else {
                return refused_binary(
                    wefton_contracts::runtime_list::LAUNCH_UNVERIFIED,
                    "binary_hash",
                );
            };
            match take_snapshot(run.state, runtime, &platform.executable, &closure) {
                Ok(snapshot) => Some(snapshot),
                Err(refused) => return Ok(listed(*refused)),
            }
        }
        // A signed-list row launches from the same verified private copy:
        // the held executable and its named helper closure are mapped into
        // the layout the row names, hashing while copying, and any mismatch
        // is refused. A held descriptor pins an inode, not bytes, so an
        // updater that can write the installed executable could change it
        // after the last hash; the copy closes that race.
        (None, _) if signed_row && os == "linux" => {
            match take_signed_snapshot(run.state, runtime, block, pinned.hash(), os, arch, &closure)
            {
                Ok(snapshot) => Some(snapshot),
                Err(refused) => return Ok(listed(*refused)),
            }
        }
        _ => None,
    };
    let installed = |closure| {
        AdmittedCandidate::new(
            pinned.path().to_path_buf(),
            pinned.launch().to_owned(),
            pinned.hash().to_owned(),
            Some(closure),
        )
    };
    #[cfg(target_os = "linux")]
    let (candidate, snapshot_digest) = match snapshot {
        Some(snapshot) => (
            AdmittedCandidate::new(
                snapshot.executable().to_path_buf(),
                snapshot.executable().to_string_lossy().into_owned(),
                pinned.hash().to_owned(),
                Some(snapshot.closure),
            ),
            Some(snapshot.digest),
        ),
        None => (installed(closure), None),
    };
    #[cfg(not(target_os = "linux"))]
    let (candidate, snapshot_digest): (AdmittedCandidate, Option<String>) =
        (installed(closure), None);
    if !signed_row
        && run
            .list
            .merged
            .deny
            .iter()
            .any(|rule| rule.version.is_none() && rule.matches(runtime, "", pinned.hash()))
    {
        return refused_binary("runtime_version_revoked", "version");
    }
    let version = match read_version(
        Path::new(&ports.data_dir_identity),
        ports.isolated.as_ref(),
        ports.timeout,
        runtime,
        &candidate,
        false,
    ) {
        Ok(version) => version,
        Err(failure) => {
            let mut result = refused_binary(&failure.reason, "version")?;
            if let Some(line) = &failure.line {
                result = result.with_text(&TextArgs {
                    runtime_id: runtime,
                    detail: line,
                    ..Default::default()
                });
            }
            return Ok(result);
        }
    };
    let version = match pi_helper_version(&candidate, block, os, arch) {
        Ok(Some(pi)) => pi,
        Ok(None) => version,
        Err(reason) => return refused_binary(&reason, "version"),
    };
    if pinned.rehash().as_deref() != Ok(pinned.hash()) {
        return refused_binary(host_pin::CHANGED, "binary_hash");
    }
    if let Some(pre) = &pre_verified
        && pre.version != version
    {
        let known = block.known_versions(os, arch).join(", ");
        return Ok(listed(
            HostProbeResult::refused(
                runtime,
                "selected_launch_unverified",
                Some("runtime_version"),
            )
            .with_text(&TextArgs {
                runtime_id: runtime,
                version: &version,
                sha256: pinned.hash(),
                min_version: &block.min_version,
                detail: &known,
                ..Default::default()
            }),
        ));
    }
    if signed_version.is_some_and(|signed| signed != version) {
        let known = block.known_versions(os, arch).join(", ");
        return Ok(listed(
            HostProbeResult::refused(
                runtime,
                "selected_launch_unverified",
                Some("runtime_version"),
            )
            .with_text(&TextArgs {
                runtime_id: runtime,
                version: &version,
                sha256: pinned.hash(),
                min_version: &block.min_version,
                detail: &known,
                ..Default::default()
            }),
        ));
    }
    if run.expected_version.is_some_and(|wanted| wanted != version) {
        // The maintenance installer re-admits a copy it wants at one
        // version: anything else is refused here, before anything is
        // published, so the ready entry keeps serving its version. The
        // snapshot above is content-addressed, so an unchanged copy
        // reuses its folder and a refused one leaves nothing new behind.
        return Ok(listed(
            HostProbeResult::refused(runtime, "runtime_version_unexpected", Some("version"))
                .with_text(&TextArgs {
                    runtime_id: runtime,
                    version: &version,
                    sha256: pinned.hash(),
                    ..Default::default()
                }),
        ));
    }
    if run
        .list
        .merged
        .deny
        .iter()
        .any(|rule| rule.matches(runtime, &version, pinned.hash()))
    {
        return refused_binary("runtime_version_revoked", "version");
    }
    // The community-runtime confirmation states what the runtime will be
    // able to read and the destinations it declares; reachability is decided
    // per project. Admission is machine-wide: it names no project.
    let args = TextArgs {
        runtime_id: runtime,
        version: &version,
        sha256: pinned.hash(),
        min_version: &block.min_version,
        os,
        ..Default::default()
    };
    let mut admitted = match admit(
        block,
        &candidate,
        &version,
        &AdmissionContext {
            inputs: &ports.list,
            isolated: isolated.as_ref(),
            records: run.records,
            data_dir_identity: &ports.data_dir_identity,
            confirm_unsigned: run.confirm_unsigned,
            actor: run.actor,
            now: run.clock.now(),
            timeout: ports.timeout,
            policy: run.list.merged.policy(runtime),
            update_policy: read_update_policy(run.state.filesystem(), runtime)?,
            pre_verified: pre_verified.as_ref(),
            fetched: run.fetched,
        },
    ) {
        Ok(admitted) => admitted,
        Err(refusal) => {
            let known = if refusal.reason == wefton_contracts::runtime_list::LAUNCH_UNVERIFIED {
                block.known_versions(os, arch).join(", ")
            } else {
                String::new()
            };
            let mut result =
                HostProbeResult::refused(runtime, refusal.reason, Some(&refusal.field)).with_text(
                    &TextArgs {
                        helper: &refusal.field,
                        detail: &known,
                        ..args
                    },
                );
            result.version = Some(version.clone());
            result.protocol_compatible = refusal.protocol_compatible;
            result.protocol_mismatch = refusal.mismatch;
            return Ok(listed(result));
        }
    };
    if let Some(digest) = &snapshot_digest {
        // The admission names the copy it runs from, so the copy is kept
        // while the record is.
        match admitted.record.as_mut() {
            Some(record) => record.snapshot = Some(digest.clone()),
            None => {
                if let Some(kept) = run.records.iter().find(|record| {
                    record.is_for(runtime, os, arch, pinned.hash())
                        && record.version == version
                        && record.admission
                            == wefton_contracts::runtime_list::admissions::LocalKind::LocalVerified
                        && record.data_dir_identity == ports.data_dir_identity
                        && record.machine_id.as_deref() == ports.list.machine_id.as_deref()
                        && record.snapshot.as_ref() != Some(digest)
                }) {
                    admitted.record = Some(LocalAdmission {
                        snapshot: Some(digest.clone()),
                        ..kept.clone()
                    });
                }
            }
        }
    }
    let identity =
        identity_from_resolved_with_digest(&admitted.identity, admitted.contract_digest.as_deref());
    let mut reviewed = RuntimeIdentity::from(&identity);
    if let Some(digest) = &admitted.contract_digest {
        reviewed.schema_hash = Some(digest.clone());
    }
    if let Err(refusal) = candidate.recheck() {
        return refused_binary(refusal.reason, refusal.field.as_str());
    }

    if runtime == "google.agy" {
        if admitted.identity.admission
            != wefton_contracts::runtime_list::resolve::AdmissionKind::Signed
        {
            let known = block.known_versions(os, arch).join(", ");
            return Ok(listed(
                HostProbeResult::refused(
                    runtime,
                    "selected_launch_unverified",
                    Some("signed_list"),
                )
                .with_text(&TextArgs {
                    runtime_id: runtime,
                    version: &version,
                    sha256: pinned.hash(),
                    min_version: &block.min_version,
                    detail: &known,
                    ..Default::default()
                }),
            ));
        }
        if !isolated.agy_login_status(&candidate, ports.timeout) {
            return Ok(listed(HostProbeResult::refused(runtime,"human_login_required",Some("login")).with_message(
                "Antigravity could not confirm its login. Run `wefton login agy`. / 無法確認 Antigravity 登入狀態。請執行 `wefton login agy`。"
            )));
        }
        if pinned.rehash().as_deref() != Ok(pinned.hash()) {
            return refused_binary(host_pin::CHANGED, "binary_hash");
        }
    }
    if admitted.identity.protocol_id == MUSE_PROTOCOL_ID {
        let help = isolated.help_surface(&candidate, ports.timeout).ok();
        let surface = help
            .as_deref()
            .and_then(super::startup_probe::muse_surface_digest);
        let missing_flag = help
            .as_deref()
            .and_then(super::startup_probe::muse_missing_flag)
            .unwrap_or("");
        match verify_muse_native(
            run.clock,
            runtime,
            pinned.path(),
            pinned.hash(),
            &version,
            surface,
        ) {
            Ok((evidence, _record)) => {
                return Ok(listed(admitted_result(
                    run, &admitted, &identity, evidence, notices, consent,
                )?));
            }
            Err(error) if error.code == ErrorCode::PluginNotReady => {
                let text = |key: &str| match error.details.get(key) {
                    Some(JsonValue::String(value)) => Some(value.clone()),
                    _ => None,
                };
                let reason = text("reason");
                let compat = reason.as_deref()
                    == Some(wefton_contracts::runtime_list::COMPAT_PROBE_UNAVAILABLE);
                let flag_args = TextArgs {
                    flag: if compat { missing_flag } else { "" },
                    ..args
                };
                return Ok(listed(
                    HostProbeResult {
                        runtime: runtime.to_owned(),
                        reason,
                        field: text("field"),
                        version: Some(version.clone()),
                        ..Default::default()
                    }
                    .with_text(&flag_args),
                ));
            }
            Err(error) => return Err(error),
        }
    }

    // The runtime is marked ready at the file it runs from: the private copy
    // where one was made.
    match verify_pinned(
        run.clock,
        runtime,
        candidate.path(),
        pinned.hash(),
        &version,
        std::slice::from_ref(&reviewed),
    ) {
        Ok((evidence, _record)) => {
            // The probe ran from the private copy where one was made: keep
            // the installed file it was verified from, so setup can tell a
            // fetched tree from an explicit binary.
            #[cfg(target_os = "linux")]
            let evidence = {
                let mut evidence = evidence;
                if snapshot_digest.is_some() {
                    evidence.source_path = Some(pinned.path().to_path_buf());
                }
                evidence
            };
            let result = admitted_result(run, &admitted, &identity, evidence, notices, consent)?;
            #[cfg(target_os = "linux")]
            if let Some(digest) = &snapshot_digest
                && result.ready
            {
                prune_snapshots(run.state, runtime, digest, run.actor);
            }
            Ok(listed(result))
        }
        Err(error) if error.code == ErrorCode::PluginNotReady => {
            let text = |key: &str| match error.details.get(key) {
                Some(JsonValue::String(value)) => Some(value.clone()),
                _ => None,
            };
            Ok(listed(
                HostProbeResult {
                    runtime: runtime.to_owned(),
                    reason: text("reason"),
                    field: text("field"),
                    version: Some(version.clone()),
                    ..Default::default()
                }
                .with_text(&args),
            ))
        }
        Err(error) => Err(error),
    }
}

/// Verify an installed npm-distributed runtime against its vendor's signed
/// package without running it: the policy version file names the release, and
/// the registry signature and archive digest must verify and every file in the
/// installed package folder must match the signed package. The files stay
/// open and bound to the verified hashes; every later probe rechecks them and
/// the folder's file list. `None` only when the runtime has no client
/// verifiable policy for this platform.
fn pre_verify(
    ports: &AdmissionPorts,
    run: &ProbeRun<'_>,
    block: &CliBlock,
    executable: &Path,
    sha256: &str,
) -> Option<PreVerify> {
    let runtime = block.runtime_id.as_str();
    use super::host_admission::{CheckedClosure, Refused};
    use super::runtime_evidence::{
        EvidenceOutcome, ListingStop, NpmCheck, PreVerified, install_root, installed_files,
        installed_version, npm_evidence,
    };
    let (os, arch) = (ports.list.os, ports.list.arch);
    let policy = run.list.merged.policy(runtime)?;
    if !policy.client_verifiable() {
        return None;
    }
    let platform = policy.platform(os, arch)?;
    let refuse = |reason: &'static str, field: &str| Some(Err(Refused::new(reason, field)));
    // A local admission is bound to this machine; without its identity
    // there is nothing to verify for.
    if ports.list.machine_id.is_none() {
        return refuse(
            wefton_contracts::runtime_list::LAUNCH_UNVERIFIED,
            "machine_id",
        );
    }
    // No fallback: without the version file nothing says which signed
    // release to check, and nothing runs before that check.
    let version_file = platform.version_file.as_deref().unwrap_or("version file");
    // A file that is neither a signed-list file nor where the vendor's
    // package puts its executable matches nothing reviewed.
    let Some(root) = install_root(executable, platform) else {
        return refuse(
            wefton_contracts::runtime_list::LAUNCH_UNVERIFIED,
            "binary_hash",
        );
    };
    let Some(installed) = installed_version(executable, platform) else {
        return refuse(
            wefton_contracts::runtime_list::VERSION_FILE_UNREADABLE,
            version_file,
        );
    };
    // A release the signed list names must be the signed list's file; no
    // other evidence admits a different file under that version.
    if matches!(
        block.row_by_version(&installed.version, os, arch),
        Ok(Some(_))
    ) {
        return refuse(
            wefton_contracts::runtime_list::LAUNCH_UNVERIFIED,
            "binary_hash",
        );
    }
    if let Err(error) = wefton_contracts::runtime_list::resolve::check_release(
        &run.list.merged,
        &wefton_contracts::runtime_list::resolve::Target {
            runtime_id: runtime,
            os,
            arch,
        },
        &installed.version,
        sha256,
    ) {
        return refuse(error.reason, "version");
    }
    let Some(coordinates) =
        platform.npm_coordinates(policy.npm_package.as_deref(), &installed.version)
    else {
        return refuse(
            wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
            "vendor_evidence",
        );
    };
    let end = probe_now() + ports.timeout;
    let listing = match installed_files(&root, end) {
        Ok(listing) => listing,
        Err(ListingStop::Unbounded) => {
            return refuse(
                wefton_contracts::runtime_list::VENDOR_ARCHIVE_UNBOUNDED,
                "installation",
            );
        }
        Err(ListingStop::NotPlain(relpath)) => {
            return Some(Err(Refused::new(
                wefton_contracts::runtime_list::HELPER_UNVERIFIED,
                relpath,
            )));
        }
    };
    let mut closure = match CheckedClosure::template(
        executable,
        &platform.executable,
        &platform.helper_templates(),
        Some(end),
    ) {
        Ok(closure) => closure,
        Err(refusal) => return Some(Err(refusal)),
    };
    let mut files = Vec::new();
    for (name, hash) in closure.hashes() {
        if let Some(helper) = platform.helpers.iter().find(|helper| helper.name == name) {
            files.push((helper.relpath.clone(), hash));
        }
    }
    for relpath in &listing {
        if files.iter().any(|(held, _)| held == relpath) {
            continue;
        }
        if *relpath == platform.executable {
            // Held through the pinned handle the probes launch; bound by
            // the caller.
            files.push((relpath.clone(), sha256.to_owned()));
            continue;
        }
        let expected = if *relpath == installed.relpath {
            Some(installed.sha256.as_str())
        } else {
            None
        };
        match closure.bind_file(&root, relpath, expected) {
            Ok(hash) => files.push((relpath.clone(), hash)),
            Err(refusal) => return Some(Err(refusal)),
        }
    }
    closure.watch_listing(root, listing);
    match npm_evidence(
        ports.list.fetch.as_ref(),
        &ports.list.npm_keys,
        &NpmCheck {
            package: &coordinates.package,
            platform_version: &coordinates.document_version,
            package_root: &coordinates.package_root,
            files: &files,
        },
        end,
    ) {
        EvidenceOutcome::Verified(evidence) => Some(Ok((
            PreVerified {
                version: installed.version,
                evidence,
                files,
            },
            closure.without_deadline(),
        ))),
        EvidenceOutcome::Offline(_) => refuse(
            wefton_contracts::runtime_list::VENDOR_EVIDENCE_UNREACHABLE,
            "vendor_evidence",
        ),
        EvidenceOutcome::Failed(_) => refuse(
            wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
            "vendor_evidence",
        ),
        EvidenceOutcome::Unbounded(_) => refuse(
            wefton_contracts::runtime_list::VENDOR_ARCHIVE_UNBOUNDED,
            "vendor_evidence",
        ),
    }
}

/// One bilingual refusal line for a copy that changed since it was
/// verified: which file no longer matches.
#[cfg(target_os = "linux")]
fn snapshot_changed(runtime: &str, relpath: &str) -> Box<HostProbeResult> {
    Box::new(
        HostProbeResult::refused(
            runtime,
            wefton_contracts::runtime_list::HELPER_UNVERIFIED,
            Some(relpath),
        )
        .with_text(&TextArgs {
            runtime_id: runtime,
            helper: relpath,
            detail: relpath,
            ..Default::default()
        }),
    )
}

/// One bilingual refusal line for a copy that could not be prepared.
#[cfg(target_os = "linux")]
fn snapshot_failed(runtime: &str, detail: &str) -> Box<HostProbeResult> {
    let mut result = HostProbeResult::refused(runtime, "runtime_ready_failed", Some("snapshot"));
    result.message = Some(format!(
        "The verified copy of {runtime} could not be prepared in the data folder ({detail})."
    ));
    result.message_zh = Some(format!(
        "無法在資料資料夾中準備 {runtime} 已驗證的副本（{detail}）。"
    ));
    Box::new(result)
}

/// Copy the verified package into the data folder (or reuse the copy there
/// after rehashing it).
#[cfg(target_os = "linux")]
fn take_snapshot(
    state: &dyn StatePorts,
    runtime: &str,
    executable_relpath: &str,
    closure: &super::host_admission::CheckedClosure,
) -> Result<super::runtime_snapshot::Snapshot, Box<HostProbeResult>> {
    use super::runtime_snapshot::{SnapshotStop, take};
    let data_root = state
        .filesystem()
        .bound_data_root()
        .map_err(|error| snapshot_failed(runtime, &error.message))?;
    // A damaged kept copy is replaced under its install's exclusive lock,
    // so a copy in use refuses the admission instead of vanishing mid-run.
    let exclusion = super::install_exclusion::data_dir_exclusion(data_root.clone());
    take(
        &data_root,
        runtime,
        executable_relpath,
        closure,
        exclusion.as_ref(),
    )
    .map_err(|stop| match stop {
        SnapshotStop::Changed(relpath) => snapshot_changed(runtime, &relpath),
        SnapshotStop::Io(detail) => snapshot_failed(runtime, &detail),
    })
}

/// Copy a signed-list row's held files into the data folder (or reuse the
/// copy there after rehashing it): the executable and its named helpers
/// mapped into the layout the row names, each file hashed while it is
/// copied. Any mismatch is refused with one bilingual line.
#[cfg(target_os = "linux")]
fn take_signed_snapshot(
    state: &dyn StatePorts,
    runtime: &str,
    block: &CliBlock,
    sha256: &str,
    os: &str,
    arch: &str,
    closure: &super::host_admission::CheckedClosure,
) -> Result<super::runtime_snapshot::Snapshot, Box<HostProbeResult>> {
    use super::runtime_snapshot::{SnapshotStop, take_signed};
    let row = match block.row_by_hash(sha256, os, arch) {
        Ok(Some((_, row))) => row,
        _ => return Err(snapshot_failed(runtime, "the signed row is not readable")),
    };
    let held = closure
        .signed_held_files(&row.executable.relpath, &row.helpers)
        .map_err(|relpath| snapshot_changed(runtime, &relpath))?;
    let data_root = state
        .filesystem()
        .bound_data_root()
        .map_err(|error| snapshot_failed(runtime, &error.message))?;
    #[cfg(test)]
    between_verify_and_copy::run();
    // A damaged kept copy is replaced under its install's exclusive lock,
    // so a copy in use refuses the admission instead of vanishing mid-run.
    let exclusion = super::install_exclusion::data_dir_exclusion(data_root.clone());
    take_signed(
        &data_root,
        runtime,
        &row.executable.relpath,
        held,
        exclusion.as_ref(),
    )
    .map_err(|stop| match stop {
        SnapshotStop::Changed(relpath) => snapshot_changed(runtime, &relpath),
        SnapshotStop::Io(detail) => snapshot_failed(runtime, &detail),
    })
}

/// Test seam: an action run between verification and the snapshot copy,
/// where an updater rewriting the installed files would race the copy.
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod between_verify_and_copy {
    type Action = Box<dyn FnMut()>;
    thread_local! {
        static ACTION: std::cell::RefCell<Option<Action>> = const { std::cell::RefCell::new(None) };
    }

    pub(crate) fn set(action: impl FnMut() + 'static) {
        ACTION.with(|slot| *slot.borrow_mut() = Some(Box::new(action)));
    }

    pub(crate) fn clear() {
        ACTION.with(|slot| *slot.borrow_mut() = None);
    }

    pub(super) fn run() {
        ACTION.with(|slot| {
            if let Some(action) = slot.borrow_mut().as_mut() {
                action();
            }
        });
    }
}

/// Drop copies no admission names, except the copy in use and the
/// previous one. A pass that does not finish prints one line and writes one
/// audit record; the launch continues either way.
#[cfg(target_os = "linux")]
fn prune_snapshots(state: &dyn StatePorts, runtime: &str, current: &str, actor: &str) {
    let Ok(data_root) = state.filesystem().bound_data_root() else {
        return;
    };
    let Ok(records) = read_admissions(state.filesystem()) else {
        return;
    };
    let mut extra = Vec::new();
    if let Ok(entries) = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
    {
        let store = super::runtime_snapshot::snapshots_dir(&data_root);
        for entry in &entries {
            if entry.state != wefton_contracts::proto_vocab::PluginState::Ready {
                continue;
            }
            if let Some(path) = entry.path.as_deref()
                && let Ok(relative) = std::path::Path::new(path).strip_prefix(&store)
                && let Some(digest) = relative
                    .components()
                    .next()
                    .and_then(|part| part.as_os_str().to_str())
            {
                extra.push(digest.to_owned());
            }
        }
    }
    let exclusion = super::install_exclusion::data_dir_exclusion(data_root.clone());
    let Some(report) = super::runtime_snapshot::prune(
        &data_root,
        &records,
        runtime,
        current,
        &extra,
        exclusion.as_ref(),
    ) else {
        return;
    };
    eprintln!("{}", wefton_cli::text_table::localize("", &report.line()));
    let _ = prune_failure_audit(state, actor, runtime);
}

/// The one audit record for a pruning pass that did not finish. Best effort
/// like the pruning itself: audit trouble never blocks a launch.
#[cfg(target_os = "linux")]
fn prune_failure_audit(
    state: &dyn StatePorts,
    actor: &str,
    runtime: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::audit::sanitize_audit_event;
    let data = JsonValue::Object(std::collections::BTreeMap::from([
        (
            "folder".to_string(),
            JsonValue::String("runtimes/snapshots".to_string()),
        ),
        (
            "outcome".to_string(),
            JsonValue::String("retry_next_time".to_string()),
        ),
    ]));
    let event = sanitize_audit_event(
        actor,
        "runtime.snapshot.prune_failed",
        &JsonValue::String(format!("runtime:{runtime}")),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

type PreVerify = Result<
    (
        super::runtime_evidence::PreVerified,
        super::host_admission::CheckedClosure,
    ),
    super::host_admission::Refused,
>;

pub(crate) fn load_list_from_file(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    path: &Path,
) -> Result<LoadedList, WeftonError> {
    super::runtime_fetch::load_explicit_list(inputs, state, now, path)
}

#[cfg(test)]
pub(crate) fn run_host_probe(
    argv: &[String],
    ports: Option<&HostProbePorts>,
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    actor: Option<&str>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(HostProbeReport, Vec<String>), WeftonError> {
    run_prepared_probe(parse_admission(argv)?, ports, state, clock, actor, consent)
}

pub(super) fn run_prepared_probe(
    options: AdmissionArgs,
    ports: Option<&HostProbePorts>,
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    actor: Option<&str>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(HostProbeReport, Vec<String>), WeftonError> {
    let Some(ports) = ports else {
        return Ok((HostProbeReport::default(), options.rest));
    };
    let admission = AdmissionPorts {
        expected_version: None,
        isolated: ports.isolated.clone(),
        list: ports.list.clone(),
        registry: ports.registry.clone(),
        manifests: None,
        data_dir_identity: ports.data_dir_identity.clone(),
        timeout: ports.timeout,
        windows_rules: false,
    };
    run_prepared_admission(options, &admission, state, clock, actor, None, consent)
}

/// Consent the way tests take it: through the production admission for a
/// stored Yes. Admission tests that predate consent pass this so their
/// hash, platform and evidence assertions keep their meaning.
#[cfg(test)]
pub(crate) fn test_consent() -> Option<super::paid_models::PaidConsent> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    super::paid_models::stored_consent(dir.path())
}

fn with_candidate_reason(mut error: WeftonError) -> WeftonError {
    error.details.insert(
        "reason".into(),
        JsonValue::String(wefton_contracts::runtime_list::CANDIDATE_ARGUMENT_INVALID.to_owned()),
    );
    error
}

fn admission_refusal(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

/// A runtime that is only in the reviewed table (no signed-list block) is never
/// admitted here. The supplied file is still hashed against this platform's
/// reviewed row, so the refusal says which thing is wrong: a matching file is
/// told that only the signed-list entry is missing, anything else keeps the
/// hash refusal.
/// Another release of a runtime whose vendor publishes checksums only: name
/// the missing signed release evidence. Nothing ran.
fn release_pending_refusal(runtime: &str, sha256: &str) -> HostProbeResult {
    HostProbeResult::refused(
        runtime,
        wefton_contracts::runtime_list::RELEASE_EVIDENCE_PENDING,
        Some("vendor_evidence"),
    )
    .with_text(&TextArgs {
        runtime_id: runtime,
        sha256,
        ..Default::default()
    })
}

// A refusal judges the same file as a normal probe, but never runs it.
// Bound the read even when the link points at a pipe or a large file.
fn pin_for_refusal(
    binary: &Path,
    timeout: Duration,
) -> Result<host_pin::PinnedBinary, &'static str> {
    let end = probe_now().checked_add(timeout).ok_or(VERSION_TIMEOUT)?;
    let path = host_pin::resolve_link(binary).ok_or(BINARY_UNREADABLE)?;
    host_pin::pin_with_deadline(&path, end)
}

fn registry_only_refusal(
    registry: &[RuntimeIdentity],
    entry: &RuntimeIdentity,
    binary: &Path,
    checksum_only: bool,
    timeout: Duration,
) -> HostProbeResult {
    let runtime = entry.runtime_id.as_str();
    let hash_refusal =
        || HostProbeResult::refused(runtime, "selected_launch_unverified", Some("binary_hash"));
    let Some(reviewed) = registry.iter().find(|other| {
        other.runtime_id == runtime
            && other.os == std::env::consts::OS
            && other.arch == std::env::consts::ARCH
    }) else {
        return hash_refusal();
    };
    let pinned = match pin_for_refusal(binary, timeout) {
        Ok(pinned) => pinned,
        Err(reason) => return HostProbeResult::refused_program(runtime, reason, binary),
    };
    if pinned.hash() != reviewed.binary_hash && checksum_only {
        return release_pending_refusal(runtime, pinned.hash());
    }
    if pinned.hash() != reviewed.binary_hash {
        return hash_refusal();
    }
    HostProbeResult::refused(
        runtime,
        wefton_contracts::runtime_list::SIGNED_ENTRY_MISSING,
        Some("signed_list"),
    )
    .with_text(&TextArgs {
        runtime_id: runtime,
        version: &reviewed.runtime_version,
        ..Default::default()
    })
}

#[allow(clippy::too_many_arguments)]
fn run_candidate_probe(
    ports: &AdmissionPorts,
    clock: &dyn ClockPort,
    list: LoadedList,
    runtime_filter: Option<String>,
    binary: Option<std::path::PathBuf>,
    staged: Option<super::runtime_staged::StagedEvidence>,
    rest: Vec<String>,
    end: Instant,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(HostProbeReport, Vec<String>), WeftonError> {
    use wefton_contracts::runtime_list::refresh::ListSource;
    use wefton_contracts::runtime_list::{CANDIDATE_ARGUMENT_INVALID, LIST_OFFLINE, NOT_OFFERED};
    let fixed = |reason: &str| {
        let (en, zh) = candidate_reason_text(reason, &TextArgs::default()).unwrap_or_default();
        format!("{en} / {zh}")
    };
    let runtime = runtime_filter.ok_or_else(|| {
        admission_refusal(
            CANDIDATE_ARGUMENT_INVALID,
            &fixed(CANDIDATE_ARGUMENT_INVALID),
        )
    })?;
    if !super::paid_models::runtime_allowed(&canonical_runtime_id(&runtime), consent) {
        return Err(admission_refusal(
            super::paid_models::PI_CONSENT_REASON,
            super::paid_models::PI_CONSENT_MESSAGE,
        ));
    }
    let binary = binary.ok_or_else(|| {
        admission_refusal(
            CANDIDATE_ARGUMENT_INVALID,
            &fixed(CANDIDATE_ARGUMENT_INVALID),
        )
    })?;
    if !matches!(
        list.source,
        ListSource::Fetched | ListSource::Cached | ListSource::Embedded
    ) {
        let reason = list
            .notice
            .as_ref()
            .map_or(LIST_OFFLINE, |(reason, _)| *reason);
        return Err(admission_refusal(reason, &fixed(reason)));
    }
    if runtime == RETIRED_RUNTIME_ID
        || (!list
            .merged
            .clis
            .iter()
            .any(|block| block.runtime_id == runtime)
            && !ports
                .registry
                .iter()
                .any(|entry| entry.runtime_id == runtime))
    {
        return Err(admission_refusal(NOT_OFFERED, &fixed(NOT_OFFERED)));
    }
    let mut effective = ports.list.clone();
    if let Some(staged) = &staged {
        effective.fetch = Arc::new(staged.clone());
    }
    let effective_ports = AdmissionPorts {
        expected_version: None,
        isolated: ports.isolated.clone(),
        list: effective,
        registry: ports.registry.clone(),
        manifests: ports.manifests.clone(),
        data_dir_identity: ports.data_dir_identity.clone(),
        timeout: ports.timeout,
        windows_rules: ports.windows_rules,
    };
    let result = probe_candidate(
        &effective_ports,
        clock,
        &list,
        &binary,
        &runtime,
        staged.as_ref(),
        end,
        consent,
    )?;
    let mut results = vec![result];
    with_list_reason(&mut results, &list);
    Ok((
        HostProbeReport {
            results,
            list: Some(list),
            notices: Vec::new(),
            candidate: true,
        },
        rest,
    ))
}

struct CandidateClock;

impl ClockPort for CandidateClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::now()
    }

    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(wefton_error(
            ErrorCode::Unsupported,
            "clock_unconfirmed",
            &Default::default(),
            &wefton_foundation::redact::held_value_registry(),
        ))
    }
}

pub(crate) fn candidate_refusal_line(error: &WeftonError) -> String {
    use wefton_contracts::runtime_list::{CANDIDATE_ARGUMENT_INVALID, CANDIDATE_PROBE_FAILED};
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(value)) => value.clone(),
        _ if error.code == ErrorCode::InvalidInput => CANDIDATE_ARGUMENT_INVALID.to_owned(),
        _ => CANDIDATE_PROBE_FAILED.to_owned(),
    };
    let (en, zh) = candidate_reason_text(&reason, &TextArgs::default()).unwrap_or_else(|| {
        candidate_reason_text(CANDIDATE_PROBE_FAILED, &TextArgs::default()).unwrap_or_default()
    });
    serde_json::json!({
        "front": "machine",
        "outcome": "invalid",
        "exit": 2,
        "reason": reason,
        "error": format!("{} / {}", sanitize_diagnostic(&en), sanitize_diagnostic(&zh)),
    })
    .to_string()
}

fn candidate_isolated_launch(
    data_dir: &Path,
    platform: &str,
    end: Instant,
) -> Arc<dyn IsolatedRuntimePort> {
    if platform == "windows" || platform == "win32" {
        return Arc::new(WindowsMxcRuntimeLaunch::new(data_dir.to_path_buf()));
    }
    match super::n01_process::recorded_bubblewrap_at(data_dir, end) {
        Ok(bwrap) => Arc::new(BubblewrapRuntimeLaunch::new(
            bwrap,
            std::env::temp_dir().join("wefton-candidate-probe"),
        )),
        Err(_) => Arc::new(NoIsolatedLaunch),
    }
}

pub(crate) fn run_candidate_probe_installed(
    argv: &[String],
    data_dir: &Path,
    platform: &str,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeReport, WeftonError> {
    use wefton_contracts::runtime_list::{
        CANDIDATE_ARGUMENT_INVALID, LIST_FILE_REQUIRED, LIST_OFFLINE, LIST_REJECTED,
        VENDOR_EVIDENCE_FAILED,
    };
    const BUDGET: Duration = Duration::from_secs(60);
    let fixed = |reason: &str| {
        let (en, zh) = candidate_reason_text(reason, &TextArgs::default()).unwrap_or_default();
        format!("{en} / {zh}")
    };
    let (binary, rest) = split_runtime_binary(argv).map_err(with_candidate_reason)?;
    let (_, rest) = split_candidate_probe(rest);
    let (runtime_filter, rest) = split_runtime_filter(&rest).map_err(with_candidate_reason)?;
    let (list_file, rest) = split_list_file(&rest).map_err(with_candidate_reason)?;
    let (vendor_dir, rest) = split_vendor_evidence(&rest).map_err(with_candidate_reason)?;
    let runtime = runtime_filter.ok_or_else(|| {
        admission_refusal(
            CANDIDATE_ARGUMENT_INVALID,
            &fixed(CANDIDATE_ARGUMENT_INVALID),
        )
    })?;
    let binary = binary.ok_or_else(|| {
        admission_refusal(
            CANDIDATE_ARGUMENT_INVALID,
            &fixed(CANDIDATE_ARGUMENT_INVALID),
        )
    })?;
    check_candidate_consent(&runtime, consent)?;
    if (platform == "windows" || platform == "win32") && list_file.is_none() {
        return Err(admission_refusal(
            LIST_FILE_REQUIRED,
            &fixed(LIST_FILE_REQUIRED),
        ));
    }
    let end = Instant::now() + BUDGET;
    let inputs = RuntimeListInputs::production(Arc::new(NoFetch));
    let clock = CandidateClock;
    let list =
        load_trusted_list_from_disk(&inputs, data_dir, clock.now(), list_file.as_deref(), end)?;
    match list.source {
        wefton_contracts::runtime_list::refresh::ListSource::Fetched
        | wefton_contracts::runtime_list::refresh::ListSource::Cached
        | wefton_contracts::runtime_list::refresh::ListSource::Embedded => {}
        wefton_contracts::runtime_list::refresh::ListSource::Floor => {
            return Err(admission_refusal(LIST_OFFLINE, &fixed(LIST_OFFLINE)));
        }
        wefton_contracts::runtime_list::refresh::ListSource::Rejected => {
            return Err(admission_refusal(LIST_REJECTED, &fixed(LIST_REJECTED)));
        }
    }
    let staged = match vendor_dir {
        Some(dir) => Some(
            super::runtime_staged::StagedEvidence::load(&dir, end).map_err(|()| {
                admission_refusal(VENDOR_EVIDENCE_FAILED, &fixed(VENDOR_EVIDENCE_FAILED))
            })?,
        ),
        None => None,
    };
    let ports = AdmissionPorts {
        expected_version: None,
        isolated: candidate_isolated_launch(data_dir, platform, end),
        list: inputs,
        registry: wefton_transports::runtime_identity::production_table()
            .entries()
            .to_vec(),
        manifests: None,
        data_dir_identity: data_dir.to_string_lossy().into_owned(),
        timeout: BUDGET,
        windows_rules: false,
    };
    let (report, _) = run_candidate_probe(
        &ports,
        &clock,
        list,
        Some(runtime),
        Some(binary),
        staged,
        rest,
        end,
        consent,
    )?;
    Ok(report)
}

// Policy reads, pinning and stage budgets share one monotonic time base.
// ClockPort::now is civil time and only controls list validity.
pub(super) fn probe_now() -> Instant {
    #[cfg(test)]
    if let Some(now) = super::runtime_test_support::probe_time::now() {
        return now;
    }
    Instant::now()
}

struct ProbeDeadline {
    end: Instant,
}

impl ProbeDeadline {
    fn at(end: Instant) -> Self {
        Self { end }
    }

    fn remaining(&self) -> Option<Duration> {
        let now = probe_now();
        if now >= self.end {
            return None;
        }
        Some(self.end - now)
    }

    fn end(&self) -> Instant {
        self.end
    }
}

// Probe a candidate whose bytes are already held open and hashed. The
// staging owner keeps the descriptor alive; the path is never consulted,
// so replacing the staged file cannot change what is probed.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub(crate) fn probe_held_candidate(
    ports: &AdmissionPorts,
    clock: &dyn ClockPort,
    list: &LoadedList,
    pinned: host_pin::PinnedBinary,
    runtime: &str,
    end: Instant,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeResult, WeftonError> {
    check_candidate_consent(runtime, consent)?;
    if probe_now() >= end {
        let mut result = HostProbeResult::refused(runtime, VERSION_TIMEOUT, Some("policy"))
            .with_candidate_text(&TextArgs {
                runtime_id: runtime,
                ..Default::default()
            });
        result.candidate = true;
        result.list_source = Some(list.source.as_str());
        return Ok(result);
    }
    probe_pinned_candidate(ports, clock, list, runtime, &pinned, None, end, consent)
}

fn check_candidate_consent(
    runtime: &str,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(), WeftonError> {
    if !super::paid_models::runtime_allowed(&canonical_runtime_id(runtime), consent) {
        return Err(admission_refusal(
            super::paid_models::PI_CONSENT_REASON,
            super::paid_models::PI_CONSENT_MESSAGE,
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn probe_candidate(
    ports: &AdmissionPorts,
    clock: &dyn ClockPort,
    trusted_list: &LoadedList,
    binary: &Path,
    runtime_id: &str,
    staged: Option<&super::runtime_staged::StagedEvidence>,
    end: Instant,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeResult, WeftonError> {
    check_candidate_consent(runtime_id, consent)?;
    let list = trusted_list;
    let runtime = runtime_id;
    let refused = |reason: &str, field: &str, args: &TextArgs<'_>| {
        let mut result =
            HostProbeResult::refused(runtime, reason, Some(field)).with_candidate_text(args);
        result.candidate = true;
        result.list_source = Some(list.source.as_str());
        result
    };
    let minimal_args = TextArgs {
        runtime_id: runtime,
        ..Default::default()
    };
    if probe_now() >= end {
        return Ok(refused(VERSION_TIMEOUT, "policy", &minimal_args));
    }
    let deadline = ProbeDeadline::at(end);
    // A linked program resolves first; the pin, hash and version
    // below judge the real file. A dangling link has no real file.
    let judged = match host_pin::resolve_link(binary) {
        Some(path) => path,
        None => return Ok(refused(BINARY_UNREADABLE, "binary", &minimal_args)),
    };
    let binary = judged.as_path();
    let pinned = match host_pin::pin_with_deadline(binary, deadline.end()) {
        Ok(pinned) => pinned,
        Err(reason) => return Ok(refused(reason, "binary", &minimal_args)),
    };
    probe_pinned_candidate(ports, clock, list, runtime, &pinned, staged, end, consent)
}

#[allow(clippy::too_many_arguments)]
fn probe_pinned_candidate(
    ports: &AdmissionPorts,
    clock: &dyn ClockPort,
    list: &LoadedList,
    runtime: &str,
    pinned: &host_pin::PinnedBinary,
    staged: Option<&super::runtime_staged::StagedEvidence>,
    end: Instant,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeResult, WeftonError> {
    check_candidate_consent(runtime, consent)?;
    let isolated = locked(ports, runtime);
    let refused = |reason: &str, field: &str, args: &TextArgs<'_>| {
        let mut result =
            HostProbeResult::refused(runtime, reason, Some(field)).with_candidate_text(args);
        result.candidate = true;
        result.list_source = Some(list.source.as_str());
        result
    };
    let minimal_args = TextArgs {
        runtime_id: runtime,
        ..Default::default()
    };
    let reviewed = ports.registry.iter().find(|entry| {
        entry.runtime_id == runtime
            && entry.os == std::env::consts::OS
            && entry.arch == std::env::consts::ARCH
    });
    let block = list.merged.block(runtime);
    let deadline = ProbeDeadline::at(end);
    let stage_budget = |stage: &'static str| {
        deadline
            .remaining()
            .ok_or_else(|| Box::new(refused(VERSION_TIMEOUT, stage, &minimal_args)))
    };
    let closure_pins = match block {
        Some(block) => match verify_signed_closure(
            block,
            pinned.path(),
            pinned.hash(),
            ports.list.os,
            ports.list.arch,
            Some(deadline.end()),
        ) {
            Ok(pins) => pins,
            Err(refusal) => {
                return Ok(refused(
                    refusal.reason,
                    refusal.field.as_str(),
                    &TextArgs {
                        runtime_id: runtime,
                        helper: &refusal.field,
                        ..Default::default()
                    },
                ));
            }
        },
        None => None,
    };
    if let Err(result) = stage_budget("closure") {
        return Ok(*result);
    }
    let candidate = AdmittedCandidate::new(
        pinned.path().to_path_buf(),
        pinned.launch().to_owned(),
        pinned.hash().to_owned(),
        closure_pins,
    );
    let denied = |version: &str| {
        list.merged
            .deny
            .iter()
            .any(|rule| rule.matches(runtime, version, pinned.hash()))
    };
    let rehash_binary = || match pinned.rehash() {
        Ok(hash) if hash == pinned.hash() => None,
        Ok(_) => Some((host_pin::CHANGED, "binary_hash")),
        Err(reason) if reason == VERSION_TIMEOUT => Some((reason, "binary")),
        Err(_) => Some((host_pin::CHANGED, "binary_hash")),
    };
    // A checksum-only publisher candidate has no signed row yet.
    // Measure compatibility only. Normal setup still requires admission.
    let staged_release = matches!(runtime, "xai.grok" | "pi.pi")
        || (matches!(runtime, "meta.muse" | "google.agy") && staged.is_some() && block.is_some());
    let hashless_one_shot = staged_release
        && reviewed.is_some()
        && block.is_some_and(|block| {
            matches!(
                block.row_by_hash(pinned.hash(), ports.list.os, ports.list.arch),
                Ok(None)
            )
        });
    if let Some(block) = block
        && !hashless_one_shot
    {
        let signed_version = match block.row_by_hash(pinned.hash(), ports.list.os, ports.list.arch)
        {
            Ok(found) => found.map(|(version, _)| version.to_owned()),
            Err(error) => {
                return Ok(refused(error.reason, "vendor_evidence", &minimal_args));
            }
        };
        match &signed_version {
            Some(signed) => {
                if denied(signed) {
                    return Ok(refused(
                        "runtime_version_revoked",
                        "version",
                        &TextArgs {
                            runtime_id: runtime,
                            version: signed,
                            ..Default::default()
                        },
                    ));
                }
                if let Err(minimum) = block.check_minimum(signed) {
                    return Ok(refused(
                        minimum.reason,
                        &minimum.field,
                        &TextArgs {
                            runtime_id: runtime,
                            version: signed,
                            min_version: &block.min_version,
                            ..Default::default()
                        },
                    ));
                }
                if let Err((reason, field)) =
                    catalog_agreement(block, pinned.hash(), ports.list.os, ports.list.arch)
                {
                    return Ok(refused(
                        reason,
                        field,
                        &TextArgs {
                            runtime_id: runtime,
                            helper: field,
                            ..Default::default()
                        },
                    ));
                }
            }
            None => {
                if list.merged.deny.iter().any(|rule| {
                    rule.runtime_id == runtime
                        && rule.version.is_none()
                        && rule
                            .executable_sha256
                            .as_deref()
                            .is_none_or(|hash| hash == pinned.hash())
                }) {
                    return Ok(refused("runtime_version_revoked", "version", &minimal_args));
                }
            }
        }
        let version_budget = match stage_budget("version") {
            Ok(budget) => budget,
            Err(result) => return Ok(*result),
        };
        let version = match read_version(
            Path::new(&ports.data_dir_identity),
            ports.isolated.as_ref(),
            version_budget,
            runtime,
            &candidate,
            true,
        ) {
            Ok(version) => version,
            Err(failure) => {
                // A candidate's words are never shown: its failures carry no line.
                let args = TextArgs {
                    runtime_id: runtime,
                    detail: "",
                    ..Default::default()
                };
                return Ok(refused(&failure.reason, "version", &args));
            }
        };
        let version = match pi_helper_version(&candidate, block, ports.list.os, ports.list.arch) {
            Ok(Some(pi)) => pi,
            Ok(None) => version,
            Err(reason) => return Ok(refused(&reason, "version", &minimal_args)),
        };
        let verified = signed_version.as_deref().unwrap_or("unverified");
        if let Some((reason, field)) = rehash_binary() {
            let args = TextArgs {
                runtime_id: runtime,
                version: verified,
                sha256: pinned.hash(),
                ..Default::default()
            };
            return Ok(refused(reason, field, &args));
        }
        if denied(&version) {
            return Ok(refused(
                "runtime_version_revoked",
                "version",
                &TextArgs {
                    runtime_id: runtime,
                    version: verified,
                    ..Default::default()
                },
            ));
        }
        if let Some(signed) = &signed_version
            && *signed != version
        {
            return Ok(refused(
                "selected_launch_unverified",
                "runtime_version",
                &TextArgs {
                    runtime_id: runtime,
                    version: signed,
                    sha256: pinned.hash(),
                    min_version: &block.min_version,
                    ..Default::default()
                },
            ));
        }
        return probe_candidate_block(
            ports,
            clock,
            list,
            runtime,
            block,
            &candidate,
            pinned,
            &version,
            verified,
            staged,
            deadline.end(),
            &stage_budget,
            &refused,
        );
    }
    // A first-release one-shot candidate has no signed row yet: either no
    // block, or a hashless row that names the version without hashes. This
    // path only reports candidate compatibility: it never writes an
    // admission.
    if staged_release && reviewed.is_some() {
        let Some(staged) = staged else {
            return Ok(refused(
                wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
                "vendor_evidence",
                &minimal_args,
            ));
        };
        let staged_expected = StagedExpectation {
            runtime: runtime.to_owned(),
            kind: policy_kind(runtime),
            npm: None,
            platform_version: None,
            package_root: None,
            exe_relpath: None,
            member: match runtime {
                "pi.pi" => Some("pi/pi".into()),
                "google.agy" => Some("antigravity".into()),
                _ => None,
            },
        };
        let package_version = match staged.verify_for_candidate(
            &staged_expected,
            &ports.list.npm_keys,
            pinned.hash(),
            deadline.end(),
        ) {
            Ok(version) => version,
            Err(reason) => return Ok(refused(reason, "vendor_evidence", &minimal_args)),
        };
        let version_budget = match stage_budget("version") {
            Ok(budget) => budget,
            Err(result) => return Ok(*result),
        };
        let version = match read_version(
            Path::new(&ports.data_dir_identity),
            ports.isolated.as_ref(),
            version_budget,
            runtime,
            &candidate,
            true,
        ) {
            Ok(version) => version,
            Err(failure) => return Ok(refused(&failure.reason, "version", &minimal_args)),
        };
        let version = match package_version {
            Some(package) if version == "0.0.0" || version == package => package,
            Some(_) => {
                return Ok(refused(
                    "selected_launch_unverified",
                    "runtime_version",
                    &minimal_args,
                ));
            }
            None => version,
        };
        if let Some(block) = block {
            if let Err(error) = block.check_minimum(&version) {
                return Ok(refused(error.reason, &error.field, &minimal_args));
            }
            if !matches!(
                block.row_by_version(&version, ports.list.os, ports.list.arch),
                Ok(None)
            ) {
                return Ok(refused(
                    "selected_launch_unverified",
                    "binary_hash",
                    &minimal_args,
                ));
            }
        }
        if let Some((reason, field)) = rehash_binary() {
            return Ok(refused(reason, field, &minimal_args));
        }
        if denied(&version) {
            return Ok(refused("runtime_version_revoked", "version", &minimal_args));
        }
        let protocol_id = match runtime {
            "xai.grok" => GROK_ACP_PROTOCOL_ID,
            "pi.pi" => PI_PROTOCOL_ID,
            "meta.muse" => MUSE_PROTOCOL_ID,
            "google.agy" => AGY_PROTOCOL_ID,
            _ => {
                return Ok(refused(
                    "runtime_schema_unreviewed",
                    "protocol",
                    &minimal_args,
                ));
            }
        };
        let mut help_ok = block.is_none_or(|b| b.protocol_id == protocol_id);
        if matches!(runtime, "xai.grok" | "pi.pi") {
            let help_budget = match stage_budget("help_surface") {
                Ok(budget) => budget,
                Err(result) => return Ok(*result),
            };
            help_ok &= isolated
                .help_surface(&candidate, help_budget)
                .ok()
                .is_some_and(|help| super::startup_probe::one_shot_candidate_help(runtime, &help));
        }
        if !help_ok {
            let mut result = refused("runtime_schema_unreviewed", "protocol", &minimal_args);
            result.protocol_compatible = Some(false);
            return Ok(result);
        }
        let reported = TextArgs {
            runtime_id: runtime,
            version: &version,
            sha256: pinned.hash(),
            ..Default::default()
        };
        return finish_candidate(
            ports,
            clock,
            list,
            runtime,
            protocol_id,
            &candidate,
            pinned,
            version.clone(),
            &version,
            &stage_budget,
            &refused,
            &reported,
            true,
        );
    }
    let Some(reviewed) = reviewed else {
        return Ok(refused(
            wefton_contracts::runtime_list::PLATFORM_UNREVIEWED,
            "platform",
            &minimal_args,
        ));
    };
    let reviewed_args = TextArgs {
        runtime_id: runtime,
        version: &reviewed.runtime_version,
        sha256: &reviewed.binary_hash,
        ..Default::default()
    };
    if pinned.hash() != reviewed.binary_hash {
        return Ok(refused(
            "selected_launch_unverified",
            "binary_hash",
            &reviewed_args,
        ));
    }
    if denied(&reviewed.runtime_version) {
        return Ok(refused(
            "runtime_version_revoked",
            "version",
            &reviewed_args,
        ));
    }
    let Some(staged) = staged else {
        return Ok(refused(
            wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
            "vendor_evidence",
            &reviewed_args,
        ));
    };
    let mut staged_expected = StagedExpectation {
        runtime: runtime.to_owned(),
        kind: policy_kind(runtime),
        npm: None,
        platform_version: None,
        package_root: None,
        exe_relpath: None,
        member: None,
    };
    if let Some(policy) = list.merged.policy(runtime) {
        staged_expected.bind_npm(
            policy,
            ports.list.os,
            ports.list.arch,
            &reviewed.runtime_version,
        );
    }
    if let Err(reason) = staged.verify_for_candidate(
        &staged_expected,
        &ports.list.npm_keys,
        pinned.hash(),
        deadline.end(),
    ) {
        return Ok(refused(reason, "vendor_evidence", &reviewed_args));
    }
    let version_budget = match stage_budget("version") {
        Ok(budget) => budget,
        Err(result) => return Ok(*result),
    };
    let version = match read_version(
        Path::new(&ports.data_dir_identity),
        ports.isolated.as_ref(),
        version_budget,
        runtime,
        &candidate,
        true,
    ) {
        Ok(version) => version,
        Err(failure) => {
            // A candidate's words are never shown: its failures carry no line.
            let args = TextArgs {
                detail: "",
                ..reviewed_args
            };
            return Ok(refused(&failure.reason, "version", &args));
        }
    };
    let version = if let Some(block) = block {
        match pi_helper_version(&candidate, block, ports.list.os, ports.list.arch) {
            Ok(Some(pi)) => pi,
            Ok(None) => version,
            Err(reason) => return Ok(refused(&reason, "version", &reviewed_args)),
        }
    } else {
        version
    };
    if let Some((reason, field)) = rehash_binary() {
        return Ok(refused(reason, field, &reviewed_args));
    }
    if version != reviewed.runtime_version {
        return Ok(refused(
            "selected_launch_unverified",
            "runtime_version",
            &reviewed_args,
        ));
    }
    if denied(&version) {
        return Ok(refused(
            "runtime_version_revoked",
            "version",
            &reviewed_args,
        ));
    }
    let reported_args = TextArgs {
        runtime_id: runtime,
        version: &reviewed.runtime_version,
        sha256: pinned.hash(),
        ..Default::default()
    };
    let protocol_id = reviewed.protocol_id.as_deref().unwrap_or("");
    let Some(contract) = protocol_contract_for(protocol_id) else {
        let mut result = refused("runtime_schema_unreviewed", "protocol_id", &reported_args);
        result.protocol_compatible = Some(false);
        return Ok(result);
    };
    let schema_budget = match stage_budget("schema_dump") {
        Ok(budget) => budget,
        Err(result) => return Ok(*result),
    };
    let context = AdmissionContext {
        inputs: &ports.list,
        isolated: isolated.as_ref(),
        records: &[],
        data_dir_identity: &ports.data_dir_identity,
        confirm_unsigned: false,
        actor: "",
        now: clock.now(),
        timeout: schema_budget,
        policy: None,
        update_policy: UpdatePolicy::AskEachVersion,
        pre_verified: None,
        fetched: None,
    };
    let dump = match schema_dump(&context, &candidate, &contract.files()) {
        Ok(dump) => dump,
        Err(refusal) => {
            let mut result = refused(refusal.reason, &refusal.field, &reported_args);
            result.protocol_compatible = refusal.protocol_compatible;
            result.protocol_mismatch = refusal.mismatch;
            return Ok(result);
        }
    };
    let report = check(contract, &|name: &str| dump.get(name).cloned());
    if !report.compatible {
        let mut result = refused("runtime_schema_unreviewed", "protocol", &reported_args);
        result.protocol_compatible = Some(false);
        result.protocol_mismatch = report.mismatches.into_iter().take(MAX_MISMATCHES).collect();
        return Ok(result);
    }
    finish_candidate(
        ports,
        clock,
        list,
        runtime,
        protocol_id,
        &candidate,
        pinned,
        version.clone(),
        &reviewed.runtime_version,
        &stage_budget,
        &refused,
        &reported_args,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn probe_candidate_block(
    ports: &AdmissionPorts,
    clock: &dyn ClockPort,
    list: &LoadedList,
    runtime: &str,
    block: &wefton_contracts::runtime_list::document::CliBlock,
    candidate: &AdmittedCandidate,
    pinned: &host_pin::PinnedBinary,
    version: &str,
    verified: &str,
    staged: Option<&super::runtime_staged::StagedEvidence>,
    end: Instant,
    stage_budget: &dyn Fn(&'static str) -> Result<Duration, Box<HostProbeResult>>,
    refused: &dyn Fn(&str, &str, &TextArgs) -> HostProbeResult,
) -> Result<HostProbeResult, WeftonError> {
    let reported_args = TextArgs {
        runtime_id: runtime,
        version: verified,
        sha256: pinned.hash(),
        ..Default::default()
    };
    let isolated = locked(ports, runtime);
    if let Some(staged) = staged {
        let kind = match block.vendor_evidence_kind {
            EvidenceKind::NpmRegistrySignature => Some(StagedKind::Npm),
            EvidenceKind::MetaManifestSha256 => Some(StagedKind::Meta),
            EvidenceKind::HttpsArchiveSha512 => Some(StagedKind::Archive),
            EvidenceKind::HttpsBinarySha512 => Some(StagedKind::Binary),
            EvidenceKind::None => None,
        };
        let template = template_row(block, ports.list.os, ports.list.arch);
        let (platform_version, package_root, exe_relpath, member) = match &template {
            Some((template_version, row)) => (
                npm_platform_version(template_version, row, version),
                row.package_root.clone(),
                Some(row.executable.relpath.clone()),
                Some(row.executable.relpath.clone()),
            ),
            None => (None, None, None, None),
        };
        let mut staged_expected = StagedExpectation {
            runtime: runtime.to_owned(),
            kind,
            npm: None,
            platform_version,
            package_root,
            exe_relpath,
            member,
        };
        if let Some(policy) = list.merged.policy(runtime) {
            staged_expected.bind_npm(policy, ports.list.os, ports.list.arch, version);
        }
        if let Err(reason) =
            staged.verify_for_candidate(&staged_expected, &ports.list.npm_keys, pinned.hash(), end)
        {
            return Ok(refused(reason, "vendor_evidence", &reported_args));
        }
    }
    let admit_budget = match stage_budget("admit") {
        Ok(budget) => budget,
        Err(result) => return Ok(*result),
    };
    let admitted = match admit(
        block,
        candidate,
        version,
        &AdmissionContext {
            inputs: &ports.list,
            isolated: isolated.as_ref(),
            records: &[],
            data_dir_identity: &ports.data_dir_identity,
            confirm_unsigned: false,
            actor: "",
            now: clock.now(),
            timeout: admit_budget,
            policy: list
                .merged
                .policy(runtime)
                .filter(|policy| policy.client_verifiable()),
            update_policy: UpdatePolicy::AskEachVersion,
            pre_verified: None,
            fetched: None,
        },
    ) {
        Ok(admitted) => admitted,
        Err(refusal) => {
            let mut result = refused(
                refusal.reason,
                &refusal.field,
                &TextArgs {
                    runtime_id: runtime,
                    version: verified,
                    sha256: pinned.hash(),
                    helper: &refusal.field,
                    ..Default::default()
                },
            );
            result.version = Some(verified.to_owned());
            result.protocol_compatible = refusal.protocol_compatible;
            result.protocol_mismatch = refusal.mismatch;
            return Ok(result);
        }
    };
    if let Err(refusal) = candidate.recheck() {
        return Ok(refused(
            refusal.reason,
            refusal.field.as_str(),
            &reported_args,
        ));
    }
    finish_candidate(
        ports,
        clock,
        list,
        runtime,
        &admitted.identity.protocol_id,
        candidate,
        pinned,
        version.to_owned(),
        verified,
        stage_budget,
        refused,
        &reported_args,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_candidate(
    ports: &AdmissionPorts,
    clock: &dyn ClockPort,
    list: &LoadedList,
    runtime: &str,
    protocol_id: &str,
    candidate: &AdmittedCandidate,
    pinned: &host_pin::PinnedBinary,
    version: String,
    verified: &str,
    stage_budget: &dyn Fn(&'static str) -> Result<Duration, Box<HostProbeResult>>,
    refused: &dyn Fn(&str, &str, &TextArgs) -> HostProbeResult,
    reported_args: &TextArgs,
    measured_only: bool,
) -> Result<HostProbeResult, WeftonError> {
    let isolated = locked(ports, runtime);
    if shipped_manifest(runtime, ports.manifests.as_deref()).is_err() {
        return Ok(refused(
            wefton_contracts::runtime_list::MANIFEST_MISSING,
            "registry",
            reported_args,
        ));
    }
    let native_budget = match stage_budget("native_verify") {
        Ok(budget) => budget,
        Err(result) => return Ok(*result),
    };
    let native_end = Instant::now() + native_budget;
    if protocol_id == MUSE_PROTOCOL_ID {
        let help_budget = match stage_budget("help_surface") {
            Ok(budget) => budget,
            Err(result) => return Ok(*result),
        };
        let surface = isolated
            .help_surface(candidate, help_budget)
            .ok()
            .and_then(|bytes| super::startup_probe::muse_surface_digest(&bytes));
        match verify_muse_native(
            clock,
            runtime,
            pinned.path(),
            pinned.hash(),
            &version,
            surface,
        ) {
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::PluginNotReady => {
                return Ok(plugin_not_ready_candidate(
                    list,
                    runtime,
                    verified,
                    &error,
                    reported_args,
                ));
            }
            Err(error) => return Err(error),
        }
    } else if measured_only {
        if let Err(error) =
            super::startup_probe::verify_candidate_measured(runtime, pinned, native_end)
        {
            if error.code == ErrorCode::PluginNotReady {
                return Ok(plugin_not_ready_candidate(
                    list,
                    runtime,
                    verified,
                    &error,
                    reported_args,
                ));
            }
            return Err(error);
        }
    } else if let Err(error) = verify_pinned(
        clock,
        runtime,
        pinned.path(),
        pinned.hash(),
        &version,
        &ports.registry,
    )
    .map(|_| ())
    {
        if error.code == ErrorCode::PluginNotReady {
            return Ok(plugin_not_ready_candidate(
                list,
                runtime,
                verified,
                &error,
                reported_args,
            ));
        }
        return Err(error);
    }
    match pinned.rehash() {
        Ok(hash) if hash == pinned.hash() => {}
        Ok(_) => {
            return Ok(refused(host_pin::CHANGED, "binary_hash", reported_args));
        }
        Err(reason) if reason == VERSION_TIMEOUT => {
            return Ok(refused(reason, "binary", reported_args));
        }
        Err(_) => {
            return Ok(refused(host_pin::CHANGED, "binary_hash", reported_args));
        }
    }
    Ok(HostProbeResult {
        runtime: runtime.to_owned(),
        candidate: true,
        list_source: Some(list.source.as_str()),
        protocol_compatible: Some(true),
        protocol_id: Some(protocol_id.to_owned()),
        version: Some(version),
        binary_hash: Some(pinned.hash().to_owned()),
        artifact_sha256: Some(pinned.hash().to_owned()),
        ..Default::default()
    })
}

fn plugin_not_ready_candidate(
    list: &LoadedList,
    runtime: &str,
    version: &str,
    error: &WeftonError,
    args: &TextArgs<'_>,
) -> HostProbeResult {
    let text = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    let mut result = HostProbeResult {
        runtime: runtime.to_owned(),
        reason: text("reason"),
        field: text("field"),
        version: Some(version.to_owned()),
        ..Default::default()
    }
    .with_candidate_text(args);
    result.candidate = true;
    result.list_source = Some(list.source.as_str());
    result
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_admission_entry(
    argv: &[String],
    ports: &AdmissionPorts,
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    actor: Option<&str>,
    fetched: Option<&super::host_admission::FetchedCopy>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(HostProbeReport, Vec<String>), WeftonError> {
    if ports.windows_rules && argv.iter().any(|word| word == CONFIRM_FLAG) {
        return Err(admission_refusal(
            "admission_confirm_unsigned_refused",
            "Windows does not accept a confirmation for an unverified runtime: it admits only what the signed list or the vendor's signature vouches for, so a confirmation alone never admits a runtime there or gives it network. Nothing was run. / Windows 不接受對未驗證執行階段的確認：只核准已簽署清單或供應商簽章所擔保的執行階段，因此僅憑確認既不會核准執行階段，也不會給予網路。未執行任何程式。",
        ));
    }
    run_prepared_admission(
        parse_admission(argv)?,
        ports,
        state,
        clock,
        actor,
        fetched,
        consent,
    )
}

pub(super) struct AdmissionArgs {
    candidate_probe: bool,
    pub(super) binary: Option<std::path::PathBuf>,
    confirm_unsigned: bool,
    pub(super) runtime_filter: Option<String>,
    list_file: Option<std::path::PathBuf>,
    vendor_dir: Option<std::path::PathBuf>,
    pub(super) update_setting: Option<UpdatePolicy>,
    pub(super) rest: Vec<String>,
}

pub(super) fn parse_admission(argv: &[String]) -> Result<AdmissionArgs, WeftonError> {
    let (candidate_probe, rest) = split_candidate_probe(argv.to_vec());
    let wrap = |error| {
        if candidate_probe {
            with_candidate_reason(error)
        } else {
            error
        }
    };
    let (binary, rest) = split_runtime_binary(&rest).map_err(wrap)?;
    let (confirm_unsigned, rest) = split_confirm_unsigned(rest);
    let (runtime_filter, rest) = split_runtime_filter(&rest).map_err(wrap)?;
    let (list_file, rest) = split_list_file(&rest).map_err(wrap)?;
    let (vendor_dir, rest) = split_vendor_evidence(&rest).map_err(wrap)?;
    let (update_setting, rest) = split_update_setting(&rest).map_err(wrap)?;
    Ok(AdmissionArgs {
        candidate_probe,
        binary,
        confirm_unsigned,
        runtime_filter,
        list_file,
        vendor_dir,
        update_setting,
        rest,
    })
}

fn run_prepared_admission(
    options: AdmissionArgs,
    ports: &AdmissionPorts,
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    actor: Option<&str>,
    fetched: Option<&super::host_admission::FetchedCopy>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<(HostProbeReport, Vec<String>), WeftonError> {
    let AdmissionArgs {
        candidate_probe,
        binary,
        confirm_unsigned,
        runtime_filter,
        list_file,
        vendor_dir,
        update_setting,
        rest,
    } = options;
    let runtime_filter = runtime_filter.map(|filter| canonical_runtime_id(&filter));
    let confirm_unsigned = confirm_unsigned && ports.list.os != "windows";
    // Without paid consent in hand, pi is refused before the list loads,
    // before anything is probed or executed, and before anything is
    // admitted — never filtered out of the results after the fact.
    if runtime_filter
        .as_deref()
        .is_some_and(|id| !super::paid_models::runtime_allowed(id, consent))
    {
        let id = runtime_filter.clone().unwrap_or_default();
        let mut report = HostProbeReport::default();
        report.results.push(
            HostProbeResult::refused(&id, super::paid_models::PI_CONSENT_REASON, None)
                .with_message(super::paid_models::PI_CONSENT_MESSAGE),
        );
        return Ok((report, rest));
    }
    if let Some(setting) = update_setting {
        let Some(runtime) = runtime_filter.as_deref() else {
            return Err(invalid(&format!(
                "{UPDATES_FLAG} applies to one runtime; add --runtime <id> / {UPDATES_FLAG} 只適用於單一執行階段；請加上 --runtime <id>"
            )));
        };
        if candidate_probe {
            return Err(with_candidate_reason(invalid(&format!(
                "{UPDATES_FLAG} is not a candidate probe option / {UPDATES_FLAG} 不是候選探查的選項"
            ))));
        }
        // Only a person at a terminal outside every sandbox decides whether
        // unverified releases are accepted; an agent's request changes nothing.
        // The human arm is the one person question, so a made-up human
        // claim over MCP, a channel, a binding or a sandbox changes nothing.
        let person = actor.is_some_and(|actor| {
            may_lead_any(actor, &[]) && wefton_cli::person::admit_person(Some(actor), false).is_ok()
        });
        if !person {
            let mut setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                .flag("runtime", runtime);
            if let Some(path) = binary.as_ref() {
                setup = setup.flag("runtime-binary", path.to_string_lossy());
            }
            let setup = setup.arg(UPDATES_FLAG).arg(setting.as_str());
            let ask = setup.clone().flag_raw("actor", "human:<name>");
            let ask_zh = setup.flag_raw("actor", "human:<名稱>");
            return Err(admission_refusal(
                ACTOR_REQUIRED,
                &format!(
                    "Only a person can change {UPDATES_FLAG} for {runtime}: ask the person to run `{ask}`. Nothing was changed. / 只有本人可以變更 {runtime} 的 {UPDATES_FLAG}：請本人執行 `{ask_zh}`。未變更任何設定。"
                ),
            ));
        }
        write_update_policy(state.filesystem(), runtime, setting)?;
    }
    let end = candidate_probe.then(|| probe_now() + ports.timeout);
    let list = match &list_file {
        Some(path) => {
            if candidate_probe {
                load_explicit_list_readonly(
                    &ports.list,
                    state,
                    clock.now(),
                    path,
                    end.expect("candidate deadline starts before policy loading"),
                )?
            } else {
                load_list_from_file(&ports.list, state, clock.now(), path)?
            }
        }
        None => {
            if candidate_probe {
                refresh_list_at_readonly(&ports.list, state, clock.now())
            } else {
                refresh_list_at(&ports.list, state, clock.now())
            }
        }
    };
    if binary.is_some()
        && let Some(expiry) = list.expiry(clock.now())
        && expiry.reason == wefton_contracts::runtime_list::LIST_EXPIRED
    {
        let (en, zh) = expiry.messages();
        return Err(admission_refusal(expiry.reason, &format!("{en} / {zh}")));
    }
    // The compiled floor (reviewed rows and trust policies) is enough to admit
    // on Windows as on Linux: a policy runtime is verified against its
    // vendor's signed package. A list the client refused (tampering,
    // rollback) still stops Windows admission outright.
    if ports.windows_rules
        && list.source == wefton_contracts::runtime_list::refresh::ListSource::Floor
        && list
            .notice
            .as_ref()
            .is_some_and(|(reason, _)| *reason == wefton_contracts::runtime_list::LIST_REJECTED)
    {
        return Err(admission_refusal(
            wefton_contracts::runtime_list::LIST_REJECTED,
            &list.human_line("setup"),
        ));
    }
    if candidate_probe {
        let end = end.expect("candidate deadline starts before policy loading");
        let staged = match vendor_dir {
            Some(dir) => Some(
                super::runtime_staged::StagedEvidence::load(&dir, end).map_err(|()| {
                    let (en, zh) = candidate_reason_text(
                        wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
                        &TextArgs::default(),
                    )
                    .unwrap_or_default();
                    admission_refusal(
                        wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
                        &format!("{en} / {zh}"),
                    )
                })?,
            ),
            None => None,
        };
        // A candidate probe checks a release against the signed list it is
        // about to sign; runtimes offered only through a trust policy are not
        // part of that list.
        let mut list = list;
        wefton_contracts::runtime_list::merge::strip_policy_blocks(&mut list.merged);
        return run_candidate_probe(
            ports,
            clock,
            list,
            runtime_filter,
            binary,
            staged,
            rest,
            end,
            consent,
        );
    }
    let records = read_admissions(state.filesystem())?;
    let mut results = Vec::new();
    let mut notices = Vec::new();
    let list_expiry = list
        .expiry(clock.now())
        .filter(|expiry| expiry.reason == wefton_contracts::runtime_list::LIST_EXPIRED);
    let expired_refusal = |runtime: &str, path: &Path| {
        let expiry = list_expiry.as_ref()?;
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
            .flag("runtime", runtime)
            .to_string();
        Some(HostProbeResult {
            message: Some(format!(
                "{runtime} needs a current signed runtime list (expired at {} UTC); run {command} when online.",
                expiry.expires_at
            )),
            message_zh: Some(format!(
                "{runtime} 需要有效的已簽署執行階段清單（已於 {} UTC 到期）；連線後執行 {command}。",
                expiry.expires_at
            )),
            ..HostProbeResult::refused_program(runtime, expiry.reason, path)
        })
    };
    // A person admits runtimes only from outside every sandbox: the
    // human arm is the one person question, so a made-up human claim
    // over MCP, a channel, a binding or a sandbox admits nothing.
    let human = actor.filter(|actor| {
        may_lead_any(actor, &[]) && wefton_cli::person::admit_person(Some(actor), false).is_ok()
    });
    let authorized = human.or(if ports.expected_version.is_some() {
        actor
    } else {
        None
    });
    // A runtime offered only through its trust policy is probed when a binary
    // is available (explicit or fetched) and the install carries the
    // policy's version file, so the vendor package can be verified before
    // anything runs. Otherwise the runtime is handled as if no policy existed.
    let policy_only = |block: &CliBlock, candidate_binary: Option<&Path>| {
        wefton_contracts::runtime_list::merge::is_policy_only(&list.merged, block)
            && !candidate_binary.is_some_and(|bin| {
                list.merged
                    .policy_platform(&block.runtime_id, ports.list.os, ports.list.arch)
                    .is_some_and(|platform| {
                        super::runtime_evidence::install_root(bin, platform).is_some()
                    })
            })
    };
    let mut active_list_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for block in &list.merged.clis {
        let runtime = block.runtime_id.as_str();
        if runtime == RETIRED_RUNTIME_ID {
            continue;
        }
        if let Some(filter) = runtime_filter.as_deref()
            && filter != runtime
        {
            continue;
        }
        // An unfiltered probe never touches pi without consent: no row,
        // no execution, no admission. An explicit `--runtime pi.pi` was
        // already refused with its reason above.
        if !super::paid_models::runtime_allowed(runtime, consent) {
            continue;
        }
        if policy_only(block, binary.as_deref()) {
            continue;
        }
        active_list_ids.insert(runtime.to_owned());
        if let Some(refused) = binary
            .as_deref()
            .and_then(|path| expired_refusal(runtime, path))
        {
            results.push(refused);
            continue;
        }
        if protocol_contract_for(&block.protocol_id).is_none() {
            let mut result =
                HostProbeResult::refused(runtime, "runtime_schema_unreviewed", Some("protocol_id"))
                    .with_text(&TextArgs {
                        runtime_id: runtime,
                        ..Default::default()
                    });
            result.list_source = Some(list.source.as_str());
            result.protocol_compatible = Some(false);
            results.push(result);
            continue;
        }
        results.push(match (&binary, authorized) {
            (Some(_), None) => HostProbeResult::refused(runtime, ACTOR_REQUIRED, Some("actor"))
                .with_message(ACTOR_MESSAGE),
            (Some(runtime_binary), Some(actor)) => probe_one_listed(
                ports,
                &ProbeRun {
                    state,
                    clock,
                    list: &list,
                    records: &records,
                    confirm_unsigned,
                    actor,
                    manifests: ports.manifests.as_deref(),
                    data_dir_identity: &ports.data_dir_identity,
                    fetched,
                    expected_version: ports.expected_version.as_deref(),
                },
                block,
                runtime_binary,
                &mut notices,
                consent,
            )?,
            (None, _) if runtime == "meta.muse" => {
                // Setup names Muse, its reviewed version and the missing
                // binary, as for a registry-only Muse below: the packed
                // floor lists Muse, so this arm, not that one, serves it.
                let newest = block
                    .versions
                    .iter()
                    .map(|row| row.version.as_str())
                    .max_by(|one, other| {
                        wefton_contracts::runtime_list::resolve::compare_for(runtime, one, other)
                    })
                    .unwrap_or(block.min_version.as_str());
                HostProbeResult::refused(runtime, NOT_SUPPLIED, None).with_text(&TextArgs {
                    runtime_id: runtime,
                    version: newest,
                    ..Default::default()
                })
            }
            (None, _) => HostProbeResult::refused(runtime, NOT_SUPPLIED, None),
        });
    }
    // An inventory placeholder is not itself an offered pi installation.
    // Grok remains visible so setup can explain its pending identity.
    let inventory_only =
        |entry: &RuntimeIdentity| entry.runtime_id == "pi.pi" && entry.binary_hash.is_empty();
    let mut seen: Vec<&str> = Vec::new();
    for entry in &ports.registry {
        if entry.runtime_id == RETIRED_RUNTIME_ID || inventory_only(entry) {
            continue;
        }
        if active_list_ids.contains(&entry.runtime_id) {
            continue;
        }
        if let Some(filter) = runtime_filter.as_deref()
            && filter != entry.runtime_id.as_str()
        {
            continue;
        }
        if !super::paid_models::runtime_allowed(&entry.runtime_id, consent) {
            continue;
        }
        if seen.contains(&entry.runtime_id.as_str()) {
            continue;
        }
        seen.push(entry.runtime_id.as_str());
        if let Some(refused) = binary
            .as_deref()
            .and_then(|path| expired_refusal(&entry.runtime_id, path))
        {
            results.push(refused);
            continue;
        }
        let reviewed_for_platform = ports.registry.iter().any(|other| {
            other.runtime_id == entry.runtime_id
                && other.os == std::env::consts::OS
                && other.arch == std::env::consts::ARCH
        });
        // Setup names a runtime whose vendor publishes checksums only and
        // whose trust policy covers this platform (an unnamed binary is not
        // a release of it; agy keeps its signed-Linux-entry refusal).
        let release_pending = runtime_filter.as_deref() == Some(entry.runtime_id.as_str())
            && entry.runtime_id != wefton_contracts::runtime_list::aliases::AGY_CANONICAL_ID
            && list.merged.policy(&entry.runtime_id).is_some_and(|policy| {
                policy.checksum_only() && policy.platform(ports.list.os, ports.list.arch).is_some()
            });
        results.push(match (&binary, authorized) {
            (Some(_), None) => {
                HostProbeResult::refused(&entry.runtime_id, ACTOR_REQUIRED, Some("actor"))
                    .with_message(ACTOR_MESSAGE)
            }
            (Some(runtime_binary), Some(_)) if reviewed_for_platform => registry_only_refusal(
                &ports.registry,
                entry,
                runtime_binary,
                release_pending,
                ports.timeout,
            ),
            (Some(runtime_binary), Some(_)) if release_pending => {
                match pin_for_refusal(runtime_binary, ports.timeout) {
                    Ok(pinned) => release_pending_refusal(&entry.runtime_id, pinned.hash()),
                    Err(reason) => {
                        HostProbeResult::refused_program(&entry.runtime_id, reason, runtime_binary)
                    }
                }
            }
            (Some(_), Some(_)) => HostProbeResult::refused(
                &entry.runtime_id,
                wefton_contracts::runtime_list::PLATFORM_UNREVIEWED,
                Some("platform"),
            )
            .with_text(&TextArgs {
                runtime_id: &entry.runtime_id,
                version: &entry.runtime_version,
                ..Default::default()
            }),
            (None, _) if entry.runtime_id == "meta.muse" => {
                HostProbeResult::refused(&entry.runtime_id, NOT_SUPPLIED, None).with_text(
                    &TextArgs {
                        runtime_id: &entry.runtime_id,
                        version: &entry.runtime_version,
                        ..Default::default()
                    },
                )
            }
            (None, _) => HostProbeResult::refused(&entry.runtime_id, NOT_SUPPLIED, None),
        });
    }
    if let Some(filter) = runtime_filter.clone() {
        let offered: Vec<String> = active_list_ids
            .iter()
            .cloned()
            .chain(
                ports
                    .registry
                    .iter()
                    .filter(|entry| {
                        !inventory_only(entry) && !active_list_ids.contains(&entry.runtime_id)
                    })
                    .map(|entry| entry.runtime_id.clone()),
            )
            .collect();
        if !offered.contains(&filter)
            && filter != wefton_contracts::runtime_list::aliases::AGY_CANONICAL_ID
            && list
                .merged
                .policy(&filter)
                .is_some_and(wefton_contracts::runtime_list::policy::RuntimePolicy::checksum_only)
        {
            // A reviewed runtime whose vendor publishes checksums only: say
            // what is missing instead of calling it unknown. (agy keeps its
            // Linux-only hint below: it is not offered on other platforms.)
            let reason = wefton_contracts::runtime_list::RELEASE_EVIDENCE_PENDING;
            let sha = binary
                .as_deref()
                .and_then(|path| pin_for_refusal(path, ports.timeout).ok())
                .map(|pinned| pinned.hash().to_owned())
                .unwrap_or_default();
            let (en, zh) = reason_text(
                reason,
                &TextArgs {
                    runtime_id: &filter,
                    sha256: &sha,
                    ..Default::default()
                },
            )
            .unwrap_or_default();
            return Err(admission_refusal(reason, &format!("{en} / {zh}")));
        }
        if !offered.contains(&filter) {
            let mut offered_sorted = offered;
            offered_sorted.sort();
            offered_sorted.dedup();
            let hint = if filter == "google.agy" && ports.list.os == "linux" {
                " (google.agy needs a signed Linux entry in the runtime list / 需要簽署的 Linux 執行環境清單項目)"
            } else {
                ""
            };
            let mut error = admission_refusal(
                "runtime_not_offered",
                &format!(
                    "runtime {filter} is not offered in this release{hint}; offered: {}",
                    offered_sorted.join(", ")
                ),
            );
            // Programs still learn why the list in use is not the fetched one.
            if let Some((reason, _)) = &list.notice {
                error
                    .details
                    .insert("listReason".into(), JsonValue::String((*reason).into()));
            }
            return Err(error);
        }
    }
    with_list_reason(&mut results, &list);
    Ok((
        HostProbeReport {
            results,
            list: Some(list),
            notices,
            candidate: false,
        },
        rest,
    ))
}

fn with_list_reason(results: &mut [HostProbeResult], list: &LoadedList) {
    let reason = list.notice.as_ref().map(|(reason, _)| *reason);
    for result in results.iter_mut() {
        result.list_reason = reason;
    }
}

#[cfg(test)]
fn probe_one(
    ports: &HostProbePorts,
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    entry: &RuntimeIdentity,
    binary: &Path,
    actor: &str,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<HostProbeResult, WeftonError> {
    let runtime = entry.runtime_id.as_str();
    if !super::paid_models::runtime_allowed(runtime, consent) {
        return Ok(
            HostProbeResult::refused(runtime, super::paid_models::PI_CONSENT_REASON, None)
                .with_message(super::paid_models::PI_CONSENT_MESSAGE),
        );
    }
    let refused_binary =
        |reason: &str, field: &str| Ok(HostProbeResult::refused(runtime, reason, Some(field)));
    // A linked program resolves first; the pin, hash and version
    // below judge the real file. A dangling link has no real file.
    let judged = match host_pin::resolve_link(binary) {
        Some(path) => path,
        None => return refused_binary(BINARY_UNREADABLE, "binary"),
    };
    let binary = judged.as_path();
    let pinned = match host_pin::pin(binary) {
        Ok(pinned) => pinned,
        Err(reason) => return Ok(HostProbeResult::refused_program(runtime, reason, binary)),
    };
    if pinned.hash() != entry.binary_hash {
        return refused_binary("selected_launch_unverified", "binary_hash");
    }
    let probe_candidate = AdmittedCandidate::new(
        pinned.path().to_path_buf(),
        pinned.launch().to_owned(),
        pinned.hash().to_owned(),
        None,
    );
    let version = match read_version(
        Path::new(&ports.data_dir_identity),
        ports.isolated.as_ref(),
        ports.timeout,
        runtime,
        &probe_candidate,
        false,
    ) {
        Ok(version) => version,
        Err(failure) => return refused_binary(&failure.reason, "version"),
    };
    if pinned.rehash().as_deref() != Ok(pinned.hash()) {
        return refused_binary(host_pin::CHANGED, "binary_hash");
    }

    let (evidence, _record) = match verify_pinned(
        clock,
        runtime,
        pinned.path(),
        pinned.hash(),
        &version,
        &ports.registry,
    ) {
        Ok(verified) => verified,
        Err(error) if error.code == ErrorCode::PluginNotReady => {
            let text = |key: &str| match error.details.get(key) {
                Some(JsonValue::String(value)) => Some(value.clone()),
                _ => None,
            };
            return Ok(HostProbeResult {
                runtime: runtime.to_owned(),
                probed: false,
                reason: text("reason"),
                field: text("field"),
                version: Some(version),
                ..Default::default()
            });
        }
        Err(error) => return Err(error),
    };

    let Some(manifest) = embedded_manifest(runtime) else {
        return Ok(
            HostProbeResult::refused(runtime, "runtime_manifest_missing", Some("registry"))
                .with_message(&manifest_missing_message()),
        );
    };
    match AdmittedProbe::publish_and_mark_ready(
        state, entry, &evidence, &manifest, actor, "", None, consent,
    ) {
        Ok(()) => {}
        Err(AdmittedFailure::Publish(error)) => return Err(error),
        Err(AdmittedFailure::Refused(refused)) => return Ok(*refused),
    }
    Ok(HostProbeResult {
        runtime: runtime.to_owned(),
        probed: true,
        evidence_ref: Some(evidence.evidence_ref.clone()),
        version: Some(evidence.version.clone()),
        binary_hash: Some(evidence.binary_hash.clone()),
        ready: true,
        ..Default::default()
    })
}

#[cfg(test)]
#[path = "host_probe_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "host_admission_tests.rs"]
mod admission_tests;

#[cfg(test)]
#[path = "admit_entry_tests.rs"]
mod admit_entry_tests;

#[cfg(test)]
#[path = "registry_lock_tests.rs"]
mod registry_lock_tests;
