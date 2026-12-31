use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::runtime_list::BINARY_SYMLINK;
use wefton_contracts::runtime_list::LAUNCH_UNVERIFIED;
use wefton_contracts::runtime_list::text::{TextArgs, reason_text};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::transport::LaunchScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};
use wefton_transports::runtime_identity::RuntimeIdentity;

use super::host_pin;
use super::host_probe::{HostProbePorts, pi_helper_version, read_version};
use super::runtime_fetch::cached_list;
use super::scoped_probe_inputs::unverified;
use super::startup_probe::{PinnedLaunch, probe_pinned_agent};

const DAY: Duration = Duration::from_secs(86_400);

fn refusal(runtime_id: &str, reason: &str, field: &str, binary: &std::path::Path) -> WeftonError {
    // Name the file like a refused program does, so the person can tell
    // which one to replace. Reasons without a catalog entry keep the
    // previous generic message.
    let detail = binary.to_string_lossy().into_owned();
    let catalog = reason_text(
        reason,
        &TextArgs {
            runtime_id,
            detail: &detail,
            ..Default::default()
        },
    );
    let mut details = [
        ("reason".into(), JsonValue::String(reason.into())),
        ("field".into(), JsonValue::String(field.into())),
        ("binary".into(), JsonValue::String(detail)),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<String, JsonValue>>();
    let message = match catalog {
        Some((en, zh)) => {
            details.insert("message_zh_tw".into(), JsonValue::String(zh));
            en
        }
        None => "selected launch is unverified".into(),
    };
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message,
        details,
    }
}

/// A version re-probe refusal. A line that fits no strict rule refuses
/// with the line shown, like the setup probe; anything else keeps the
/// plain selected-launch shape.
fn version_refusal(
    runtime_id: &str,
    failure: &super::host_probe::VersionReadFailure,
    binary: &std::path::Path,
) -> WeftonError {
    let Some(line) = failure.line.as_deref() else {
        return refusal(runtime_id, &failure.reason, "version", binary);
    };
    let (en, zh) = reason_text(
        &failure.reason,
        &TextArgs {
            runtime_id,
            detail: line,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: en,
        details: [
            ("reason".into(), JsonValue::String(failure.reason.clone())),
            ("field".into(), JsonValue::String("version".into())),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]
        .into_iter()
        .collect(),
    }
}

fn platform_refusal(runtime_id: &str, registry: &[RuntimeIdentity]) -> WeftonError {
    if runtime_id != "meta.muse" {
        // No file is known yet: the platform check runs before any path
        // resolves, so this refusal keeps the generic shape.
        return WeftonError {
            code: ErrorCode::PluginNotReady,
            message: "selected launch is unverified".into(),
            details: [
                (
                    "reason".into(),
                    JsonValue::String("runtime_platform_unreviewed".into()),
                ),
                ("field".into(), JsonValue::String("platform".into())),
            ]
            .into_iter()
            .collect(),
        };
    }
    let version = registry
        .iter()
        .find(|entry| entry.runtime_id == runtime_id)
        .map(|entry| entry.runtime_version.as_str())
        .unwrap_or("");
    let (en, zh) = reason_text(
        "runtime_platform_unreviewed",
        &TextArgs {
            runtime_id,
            version,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: en,
        details: [
            (
                "reason".into(),
                JsonValue::String("runtime_platform_unreviewed".into()),
            ),
            ("field".into(), JsonValue::String("platform".into())),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]
        .into_iter()
        .collect(),
    }
}

fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn time(row: &StoredRecord, key: &str) -> Option<SystemTime> {
    let nanos: u128 = text(row, key)?.parse().ok()?;
    let seconds = u64::try_from(nanos / 1_000_000_000).ok()?;
    UNIX_EPOCH.checked_add(Duration::new(seconds, (nanos % 1_000_000_000) as u32))
}

fn pi_launch_version(
    state: &dyn StatePorts,
    inputs: &super::runtime_fetch::RuntimeListInputs,
    candidate: &super::host_admission::AdmittedCandidate,
    binary: &std::path::Path,
    now: std::time::SystemTime,
) -> Result<String, WeftonError> {
    let refusal = |reason: &str, field: &str| refusal("pi.pi", reason, field, binary);
    let list =
        cached_list(inputs, state, now).map_err(|denied| refusal(denied.reason, &denied.field))?;
    let block = list
        .block("pi.pi")
        .ok_or_else(|| refusal(LAUNCH_UNVERIFIED, "runtime_id"))?;
    pi_helper_version(
        candidate,
        block,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
    .map_err(|reason| refusal(&reason, "version"))?
    .ok_or_else(|| refusal(LAUNCH_UNVERIFIED, "runtime_id"))
}

pub(crate) struct LaunchProbe {
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn ClockPort>,
    ports: HostProbePorts,
}

impl LaunchProbe {
    pub(crate) fn new(
        state: Arc<dyn StatePorts>,
        clock: Arc<dyn ClockPort>,
        ports: HostProbePorts,
    ) -> Self {
        Self {
            state,
            clock,
            ports,
        }
    }

    pub(crate) fn ensure(&self, scope: &LaunchScope, runtime_id: &str) -> Result<(), WeftonError> {
        // Refuse unrecorded identities before any scope shortcut.
        if matches!(runtime_id, "xai.grok" | "pi.pi") {
            let mut matches = self.ports.registry.iter().filter(|entry| {
                entry.runtime_id == runtime_id
                    && entry.os == std::env::consts::OS
                    && entry.arch == std::env::consts::ARCH
            });
            let entry = matches.next().ok_or_else(|| unverified("runtime_id"))?;
            if matches.next().is_some() {
                return Err(unverified("runtime_id"));
            }
            if entry.binary_hash.is_empty() {
                return Err(unverified("binary hash not yet recorded"));
            }
            if entry.binary_hash.len() != 64
                || !entry
                    .binary_hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(unverified("binary_hash"));
            }
        }
        if scope.project_id.is_empty()
            || scope.agent_id.is_empty()
            || scope.session_id.is_empty()
            || runtime_id.is_empty()
        {
            if matches!(runtime_id, "xai.grok" | "pi.pi") {
                return Err(unverified("scope"));
            }
            return Ok(());
        }
        let store = self.state.project_store(&scope.project_id)?;
        let Some(agent) = store.get("agents", &scope.agent_id)? else {
            if matches!(runtime_id, "xai.grok" | "pi.pi") {
                return Err(unverified("agent"));
            }
            return Ok(());
        };
        if text(&agent, "projectId") != Some(scope.project_id.as_str())
            || text(&agent, "runtimePluginId") != Some(runtime_id)
        {
            if matches!(runtime_id, "xai.grok" | "pi.pi") {
                return Err(unverified("agent"));
            }
            return Ok(());
        }
        let ready =
            wefton_plugins::registry::n01_registry_file::inventory(self.state.filesystem())?
                .into_iter()
                .find(|entry| entry.id == runtime_id && entry.state == PluginState::Ready)
                .and_then(|entry| entry.path)
                .ok_or_else(|| unverified("runtime_binary"))?;
        let mut matching = self.ports.registry.iter().filter(|entry| {
            entry.runtime_id == runtime_id
                && entry.os == std::env::consts::OS
                && entry.arch == std::env::consts::ARCH
        });
        let reviewed = match matching.next() {
            Some(reviewed) => reviewed,
            None if self
                .ports
                .registry
                .iter()
                .any(|entry| entry.runtime_id == runtime_id) =>
            {
                return Err(platform_refusal(runtime_id, &self.ports.registry));
            }
            None => return Err(unverified("runtime_id")),
        };
        if matching.next().is_some() {
            return Err(unverified("runtime_id"));
        }
        if reviewed.binary_hash.is_empty() {
            return Err(unverified("binary hash not yet recorded"));
        }
        let path = std::path::Path::new(&ready);
        if let Ok(canonical) = std::fs::canonicalize(path)
            && let Some(canonical) = canonical.to_str()
            && self.has_fresh_row(store, &scope.agent_id, runtime_id, reviewed, canonical)?
        {
            return Ok(());
        }
        // Setup records the real file a link leads to, so a link in the
        // ready record is a changed one.
        if let Ok(_target) = std::fs::read_link(path)
            && let Ok(resolved) = std::fs::canonicalize(path)
        {
            return Err(refusal(runtime_id, BINARY_SYMLINK, "binary", &resolved));
        }
        let pinned =
            host_pin::pin(path).map_err(|reason| refusal(runtime_id, reason, "binary", path))?;
        if pinned.hash() != reviewed.binary_hash {
            // Same message as before; the refused file goes in the details.
            let mut error = unverified("binary_hash");
            let file = pinned.path().to_string_lossy().into_owned();
            error
                .details
                .insert("binary".into(), JsonValue::String(file));
            return Err(error);
        }

        let probe_candidate = super::host_admission::AdmittedCandidate::new(
            pinned.path().to_path_buf(),
            pinned.launch().to_owned(),
            pinned.hash().to_owned(),
            None,
        );
        // Community version evidence is the isolated add probe, bound to this exact hash.
        let version = if runtime_id.starts_with("unverified.") {
            reviewed.runtime_version.clone()
        } else {
            match read_version(
                std::path::Path::new(&self.ports.data_dir_identity),
                self.ports.isolated.as_ref(),
                self.ports.timeout,
                runtime_id,
                &probe_candidate,
                false,
            ) {
                Ok(version) => version,
                Err(failure) if failure.reason == super::runtime_isolated::VERSION_UNREADABLE => {
                    reviewed.runtime_version.clone()
                }
                Err(failure) => return Err(version_refusal(runtime_id, &failure, pinned.path())),
            }
        };
        // pi answers `--version` from the `package.json` beside it, which the
        // executable-only probe sandbox cannot see (it answers `0.0.0`
        // alone). Resolve the signed row again and read the hash-pinned
        // helper instead, the same evidence the probe snapshot carries.
        let version = if runtime_id == "pi.pi" {
            pi_launch_version(
                self.state.as_ref(),
                &self.ports.list,
                &probe_candidate,
                pinned.path(),
                self.clock.now(),
            )?
        } else {
            version
        };
        if pinned.rehash().as_deref() != Ok(pinned.hash()) {
            return Err(refusal(
                runtime_id,
                host_pin::CHANGED,
                "binary_hash",
                pinned.path(),
            ));
        }
        probe_pinned_agent(
            store,
            self.clock.as_ref(),
            PinnedLaunch {
                runtime_id,
                agent_id: &scope.agent_id,
                binary: pinned.path(),
                pinned_hash: pinned.hash(),
            },
            &version,
            &self.ports.registry,
        )?;
        Ok(())
    }

    fn has_fresh_row(
        &self,
        store: &dyn wefton_state_ports::store::StorePort,
        agent_id: &str,
        runtime_id: &str,
        reviewed: &RuntimeIdentity,
        binary_path: &str,
    ) -> Result<bool, WeftonError> {
        let now = self.clock.now();
        let rows = store.list("runtime-probes", &|row| {
            text(row, "agentId") == Some(agent_id)
                && text(row, "runtime") == Some(runtime_id)
                && text(row, "runtimeVersion") == Some(reviewed.runtime_version.as_str())
                && text(row, "binaryPath") == Some(binary_path)
                && text(row, "binaryHash") == Some(reviewed.binary_hash.as_str())
                && text(row, "schemaHash") == reviewed.schema_hash.as_deref()
                && text(row, "os") == Some(std::env::consts::OS)
                && matches!((time(row, "observedAtNanos"), time(row, "expiresAtNanos")),
                    (Some(observed), Some(expires))
                        if observed <= now && expires > now && observed.checked_add(DAY) == Some(expires))
        })?;
        Ok(!rows.is_empty())
    }
}

#[cfg(test)]
#[path = "launch_probe_tests.rs"]
mod tests;
