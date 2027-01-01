use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::runtime_list::COMPAT_PROBE_UNAVAILABLE;
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};
use wefton_transports::runtime_identity::RuntimeIdentity;

#[cfg(test)]
thread_local! { pub(super) static RT1_PROFILE: std::cell::RefCell<Option<JsonValue>> = const { std::cell::RefCell::new(None) }; }

static NEXT_PROBE: AtomicU64 = AtomicU64::new(0);

fn refusal(reason: &str, field: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: "selected runtime is unverified".into(),
        details: [
            ("reason".into(), JsonValue::String(reason.into())),
            ("field".into(), JsonValue::String(field.into())),
        ]
        .into_iter()
        .collect(),
    }
}

fn unverified(field: &str) -> WeftonError {
    refusal("selected_launch_unverified", field)
}

/// Identify the rejected binary without exposing its parent directories.
pub(super) fn name_binary(mut error: WeftonError, path: &Path) -> WeftonError {
    if let Some(name) = path.file_name() {
        error.message = format!("File / 檔案 {name:?}: {}", error.message);
    }
    error
}

#[derive(Clone)]
pub struct ProbeEvidence {
    pub runtime: String,
    pub version: String,
    pub binary_hash: String,
    /// The file the runtime runs from: the private snapshot copy where one
    /// was made, else the installed file.
    pub binary_path: std::path::PathBuf,
    /// The installed file the copy was verified from, when the runtime runs
    /// from a private snapshot copy. Setup uses it to tell a fetched tree
    /// from an explicit binary: only a fetched source resurrects its row.
    pub source_path: Option<std::path::PathBuf>,
    pub schema_hash: String,
    pub os: String,
    pub evidence_ref: String,
    pub observed_at: SystemTime,
    pub expires_at: SystemTime,
    pub admission_kind: Option<String>,
}

impl ProbeEvidence {
    pub(crate) fn measured(
        clock: &dyn ClockPort,
        runtime_id: &str,
        binary: &Path,
        pinned_hash: &str,
        version: &str,
        isolated_schema_hash: Option<String>,
    ) -> Result<(Self, InsertRecord), WeftonError> {
        let Some(schema_hash) = isolated_schema_hash.filter(|value| !value.is_empty()) else {
            return Err(refusal(COMPAT_PROBE_UNAVAILABLE, "compat"));
        };
        let entry = RuntimeIdentity {
            runtime_id: runtime_id.to_owned(),
            runtime_version: version.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            binary_hash: pinned_hash.to_owned(),
            schema_hash: Some(schema_hash),
            protocol_id: None,
        };
        verify_runtime(
            clock,
            runtime_id,
            None,
            binary,
            Some(pinned_hash),
            version,
            &[entry],
        )
    }

    pub(crate) fn insert_record(&self) -> InsertRecord {
        let timestamp = self
            .observed_at
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_nanos().to_string())
            .unwrap_or_default();
        let expires = self
            .expires_at
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_nanos().to_string())
            .unwrap_or_default();
        let binary_text = self.binary_path.to_string_lossy().into_owned();
        let mut fields: Vec<(String, JsonValue)> = [
            ("runtime", self.runtime.clone()),
            ("runtimeVersion", self.version.clone()),
            ("os", self.os.clone()),
            ("binaryHash", self.binary_hash.clone()),
            ("binaryPath", binary_text),
            ("schemaHash", self.schema_hash.clone()),
            ("observedAtNanos", timestamp),
            ("expiresAtNanos", expires),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), JsonValue::String(value)))
        .collect();
        if let Some(kind) = &self.admission_kind {
            fields.push(("admissionKind".to_owned(), JsonValue::String(kind.clone())));
        }
        // Only a run from a private snapshot copy names its source: the
        // installed file the copy was verified from.
        if let Some(source) = &self.source_path {
            fields.push((
                "sourcePath".to_owned(),
                JsonValue::String(source.to_string_lossy().into_owned()),
            ));
        }
        InsertRecord {
            id: self.evidence_ref.clone(),
            fields: fields.into_iter().collect(),
        }
    }
}

pub(crate) fn selected_runtime(
    store: &dyn StorePort,
    agent_id: &str,
) -> Result<String, WeftonError> {
    let agent = store
        .get("agents", agent_id)?
        .ok_or_else(|| unverified("agent_id"))?;
    match agent.fields.get("runtimePluginId") {
        Some(JsonValue::String(runtime)) if !runtime.is_empty() => Ok(runtime.clone()),
        None | Some(JsonValue::Null) | Some(JsonValue::String(_)) => {
            Err(refusal("runtime_not_selected", "runtimePluginId"))
        }
        _ => Err(unverified("runtimePluginId")),
    }
}

fn scope_runtime<'a>(
    state: &'a dyn StatePorts,
    scope: &wefton_execution_ports::transport::LaunchScope,
) -> Result<(&'a dyn StorePort, String), WeftonError> {
    if scope.project_id.is_empty() {
        return Err(refusal("session_project_missing", "project_id"));
    }
    if scope.agent_id.is_empty() {
        return Err(unverified("agent_id"));
    }
    if scope.session_id.is_empty() {
        return Err(unverified("session_id"));
    }
    let store = state.project_store(&scope.project_id)?;
    let agent = store
        .get("agents", &scope.agent_id)?
        .ok_or_else(|| unverified("agent_id"))?;
    if !matches!(agent.fields.get("projectId"), Some(JsonValue::String(project)) if project == &scope.project_id)
    {
        return Err(unverified("project_id"));
    }
    Ok((store, selected_runtime(store, &scope.agent_id)?))
}

fn fingerprint(binary: &Path) -> Result<String, WeftonError> {
    let file = std::fs::File::open(binary).map_err(|_| unverified("binary"))?;
    if !file.metadata().map_err(|_| unverified("binary"))?.is_file() {
        return Err(unverified("binary"));
    }
    hash_file(&file)
}

/// `hash_reader` for a whole file: an unchanged program is not read again.
pub(crate) fn hash_file(file: &std::fs::File) -> Result<String, WeftonError> {
    wefton_isolation_backends::file_digest::sha256_of(file, &mut |_| false)
        .map_err(|_| unverified("binary"))
}

pub(crate) fn hash_reader(reader: &mut impl Read) -> Result<String, WeftonError> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 16384];
    loop {
        let read = reader.read(&mut buffer).map_err(|_| unverified("binary"))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    let binary_hash: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(binary_hash)
}

pub(crate) struct ProbeCache {
    state: std::sync::Arc<dyn StatePorts>,
    clock: std::sync::Arc<dyn ClockPort>,
    registry: Vec<RuntimeIdentity>,
    entries: std::sync::Mutex<std::collections::BTreeMap<(String, String, String), ProbeEvidence>>,
}

impl ProbeCache {
    pub(crate) fn new(
        state: std::sync::Arc<dyn StatePorts>,
        clock: std::sync::Arc<dyn ClockPort>,
        registry: Vec<RuntimeIdentity>,
    ) -> Self {
        Self {
            state,
            clock,
            registry,
            entries: Default::default(),
        }
    }

    pub(crate) fn probe_scope(
        &self,
        scope: &wefton_execution_ports::transport::LaunchScope,
        binary: &Path,
        version: &str,
    ) -> Result<ProbeEvidence, WeftonError> {
        let (store, runtime) = scope_runtime(self.state.as_ref(), scope)?;
        let project = &scope.project_id;
        let agent = &scope.agent_id;
        let binary = std::fs::canonicalize(binary).map_err(|_| unverified("binary"))?;
        let hash = fingerprint(&binary)?;
        let mut entries = self.entries.lock().map_err(|_| unverified("probe_cache"))?;
        let key = (project.to_owned(), runtime, hash);
        let now = self.clock.now();
        if let Some(found) = entries.get(&key)
            && found.binary_path == binary && found.expires_at > now && found.observed_at <= now && found.version == version
                && store.get("runtime-probes", &found.evidence_ref)?.is_some_and(|row| {
                    matches!(row.fields.get("binaryPath"), Some(JsonValue::String(value)) if Some(value.as_str()) == found.binary_path.to_str())
                        && matches!(row.fields.get("binaryHash"), Some(JsonValue::String(value)) if value == &found.binary_hash)
                        && matches!(row.fields.get("schemaHash"), Some(JsonValue::String(value)) if value == &found.schema_hash)
                        && matches!(row.fields.get("runtime"), Some(JsonValue::String(value)) if value == &found.runtime)
                        && matches!(row.fields.get("runtimeVersion"), Some(JsonValue::String(value)) if value == &found.version)
                        && matches!(row.fields.get("os"), Some(JsonValue::String(value)) if value == &found.os)
                        && matches!(row.fields.get("observedAtNanos"), Some(JsonValue::String(value)) if found.observed_at.duration_since(UNIX_EPOCH).is_ok_and(|time| value == &time.as_nanos().to_string()))
                        && matches!(row.fields.get("expiresAtNanos"), Some(JsonValue::String(value)) if found.expires_at.duration_since(UNIX_EPOCH).is_ok_and(|time| value == &time.as_nanos().to_string()))
                }) {
            return Ok(found.clone());
        }
        let found = probe_into(
            store,
            Some(self.state.store()),
            self.clock.as_ref(),
            agent,
            &binary,
            version,
            &self.registry,
        )?;
        entries.insert(
            (
                project.to_owned(),
                found.runtime.clone(),
                found.binary_hash.clone(),
            ),
            found.clone(),
        );
        Ok(found)
    }
}

pub fn probe_scope(
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    scope: &wefton_execution_ports::transport::LaunchScope,
    binary: &Path,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<ProbeEvidence, WeftonError> {
    let (store, _) = scope_runtime(state, scope)?;
    probe_into(
        store,
        Some(state.store()),
        clock,
        &scope.agent_id,
        binary,
        version,
        registry,
    )
}

#[cfg(test)]
pub(crate) fn probe(
    store: &dyn StorePort,
    clock: &dyn ClockPort,
    agent_id: &str,
    binary: &Path,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<ProbeEvidence, WeftonError> {
    probe_into(store, None, clock, agent_id, binary, version, registry)
}

pub(crate) fn probe_into(
    store: &dyn StorePort,
    global: Option<&dyn StorePort>,
    clock: &dyn ClockPort,
    agent_id: &str,
    binary: &Path,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<ProbeEvidence, WeftonError> {
    let runtime = selected_runtime(store, agent_id)?;
    let (evidence, record) = verify_runtime(
        clock,
        &runtime,
        Some(agent_id),
        binary,
        None,
        version,
        registry,
    )?;
    if let Some(global) = global {
        global.insert("runtime-probes", &record)?;
    }
    store.insert("runtime-probes", &record)?;
    Ok(evidence)
}

pub(crate) fn probe_runtime(
    store: &dyn StorePort,
    clock: &dyn ClockPort,
    runtime_id: &str,
    agent_id: Option<&str>,
    binary: &Path,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<ProbeEvidence, WeftonError> {
    let (evidence, record) =
        verify_runtime(clock, runtime_id, agent_id, binary, None, version, registry)?;
    store.insert("runtime-probes", &record)?;
    Ok(evidence)
}

pub(crate) fn verify_pinned(
    clock: &dyn ClockPort,
    runtime_id: &str,
    binary: &Path,
    pinned_hash: &str,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<(ProbeEvidence, InsertRecord), WeftonError> {
    verify_runtime(
        clock,
        runtime_id,
        None,
        binary,
        Some(pinned_hash),
        version,
        registry,
    )
}

/// Candidate-only surface check against flags already used by the shipped
/// one-shot profiles. It is not a signed admission or a real turn test.
pub(crate) fn one_shot_candidate_help(runtime: &str, help: &[u8]) -> bool {
    let flags: &[&str] = match runtime {
        "xai.grok" => &["-p", "--output-format", "--always-approve"],
        "pi.pi" => &[
            "-p",
            "--mode",
            "--provider",
            "--tools",
            "--no-context-files",
            "--extension",
            "--skill",
            "--session-dir",
            "--session-id",
        ],
        _ => return false,
    };
    let Ok(text) = std::str::from_utf8(help) else {
        return false;
    };
    flags.iter().all(|flag| {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .any(|token| token == *flag)
    })
}

pub(crate) const MUSE_REQUIRED_FLAGS: [&str; 8] = [
    "--json",
    "--disable-approval",
    "--yolo",
    "--trust-workspace",
    "--model",
    "--reasoning-effort",
    "--contributor-mode",
    "--session-id",
];

pub(crate) fn muse_missing_flag(help: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(help);
    MUSE_REQUIRED_FLAGS
        .iter()
        .find(|flag| !text.contains(*flag))
        .copied()
}

pub(crate) fn muse_surface_digest(help: &[u8]) -> Option<String> {
    if muse_missing_flag(help).is_some() {
        return None;
    }
    let mut slice = help;
    hash_reader(&mut slice).ok()
}

pub(crate) fn verify_muse_pinned(
    clock: &dyn ClockPort,
    runtime_id: &str,
    binary: &Path,
    pinned_hash: &str,
    version: &str,
    schema_hash: Option<String>,
) -> Result<(ProbeEvidence, InsertRecord), WeftonError> {
    if !wefton_contracts::runtime_list::is_sha256_hex(pinned_hash) {
        return Err(name_binary(unverified("binary_hash"), binary));
    }
    ProbeEvidence::measured(clock, runtime_id, binary, pinned_hash, version, schema_hash)
}

pub(crate) fn publish_probe_row(
    store: &dyn StorePort,
    evidence: &ProbeEvidence,
) -> Result<(), WeftonError> {
    store
        .insert("runtime-probes", &evidence.insert_record())
        .map(|_| ())
}

pub(crate) struct PinnedLaunch<'a> {
    pub runtime_id: &'a str,
    pub agent_id: &'a str,
    pub binary: &'a Path,
    pub pinned_hash: &'a str,
}

pub(crate) fn probe_pinned_agent(
    store: &dyn StorePort,
    clock: &dyn ClockPort,
    launch: PinnedLaunch<'_>,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<ProbeEvidence, WeftonError> {
    let (evidence, record) = verify_runtime(
        clock,
        launch.runtime_id,
        Some(launch.agent_id),
        launch.binary,
        Some(launch.pinned_hash),
        version,
        registry,
    )?;
    store.insert("runtime-probes", &record)?;
    Ok(evidence)
}

fn check_native_profile(runtime: &str) -> Result<(), WeftonError> {
    let catalog = wefton_environment_rules::native_catalog::native_catalog()
        .map_err(|_| unverified("runtime_records"))?;
    #[cfg(test)]
    let mut catalog = catalog;
    #[cfg(test)]
    RT1_PROFILE.with(|profile| {
        if let Some(profile) = profile.borrow().clone() {
            catalog.profiles.push(profile);
        }
    });
    let profiles: Vec<_> = catalog
        .profiles
        .iter()
        .filter_map(|profile| {
            let JsonValue::Object(row) = profile else {
                return None;
            };
            matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == runtime)
                .then_some(row)
        })
        .collect();
    if profiles.len() != 1 {
        return Err(unverified("runtime_id"));
    }
    let Some(JsonValue::Array(capabilities)) = profiles[0].get("capabilities") else {
        return Err(unverified("capabilities"));
    };
    // A one-shot profile requires only its declared turn capability:
    // whether the runtime is offered at all is the admission decision, not
    // this check (like the Muse carve-out, which lives elsewhere).
    let required: &[&str] = if matches!(
        runtime,
        "meta.muse" | "github.copilot" | "google.agy" | "xai.grok" | "pi.pi"
    ) {
        &["send_turn"]
    } else {
        &["send_turn", "stream_events"]
    };
    if required.iter().any(|required| {
        !capabilities
            .iter()
            .any(|value| matches!(value, JsonValue::String(name) if name == required))
    }) {
        return Err(unverified("capabilities"));
    }
    Ok(())
}

pub(crate) fn verify_candidate_measured(
    runtime: &str,
    pinned: &super::host_pin::PinnedBinary,
    end: std::time::Instant,
) -> Result<(), WeftonError> {
    check_native_profile(runtime)?;
    if !wefton_contracts::runtime_list::is_sha256_hex(pinned.hash()) {
        return Err(name_binary(unverified("binary_hash"), pinned.path()));
    }
    if std::time::Instant::now() >= end {
        return Err(refusal(
            wefton_contracts::runtime_list::VERSION_TIMEOUT,
            "binary",
        ));
    }
    match pinned.rehash() {
        Ok(hash) if hash == pinned.hash() => Ok(()),
        Ok(_) => Err(name_binary(unverified("binary_hash"), pinned.path())),
        Err(reason) if reason == wefton_contracts::runtime_list::VERSION_TIMEOUT => {
            Err(refusal(reason, "binary"))
        }
        Err(_) => Err(name_binary(unverified("binary_hash"), pinned.path())),
    }
}

fn verify_runtime(
    clock: &dyn ClockPort,
    runtime: &str,
    agent_id: Option<&str>,
    binary: &Path,
    pinned_hash: Option<&str>,
    version: &str,
    registry: &[RuntimeIdentity],
) -> Result<(ProbeEvidence, InsertRecord), WeftonError> {
    let runtime = runtime.to_owned();
    if !runtime.starts_with("unverified.") {
        check_native_profile(&runtime)?;
    }
    let mut entries = registry.iter().filter(|entry| {
        entry.runtime_id == runtime
            && entry.os == std::env::consts::OS
            && entry.arch == std::env::consts::ARCH
    });
    let entry = match entries.next() {
        Some(entry) => entry,
        None if registry.iter().any(|entry| entry.runtime_id == runtime) => {
            return Err(refusal("runtime_platform_unreviewed", "platform"));
        }
        None => return Err(unverified("runtime_id")),
    };
    if entries.next().is_some() {
        return Err(unverified("runtime_id"));
    }
    if version != entry.runtime_version {
        return Err(unverified("runtime_version"));
    }
    let binary_path = std::fs::canonicalize(binary).map_err(|_| unverified("binary"))?;
    let binary_text = binary_path.to_str().ok_or_else(|| unverified("binary"))?;
    let binary_hash = match pinned_hash {
        Some(hash) => hash.to_owned(),
        None => fingerprint(&binary_path)?,
    };
    if binary_hash != entry.binary_hash {
        return Err(name_binary(unverified("binary_hash"), &binary_path));
    }
    let now = clock.now();
    let expires_at = now
        .checked_add(Duration::from_secs(24 * 60 * 60))
        .ok_or_else(|| unverified("expiry"))?;
    let timestamp = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| unverified("clock"))?
        .as_nanos();
    let id = format!(
        "probe-{timestamp}-{}",
        NEXT_PROBE.fetch_add(1, Ordering::Relaxed)
    );
    let os = std::env::consts::OS.to_owned();
    let fields = agent_id
        .map(|agent| ("agentId", agent.to_owned()))
        .into_iter()
        .chain([
            ("runtime", runtime.clone()),
            ("runtimeVersion", version.to_owned()),
            ("os", os.clone()),
            ("binaryHash", binary_hash.clone()),
            ("binaryPath", binary_text.to_owned()),
            ("schemaHash", entry.schema_hash.clone().unwrap_or_default()),
            ("observedAtNanos", timestamp.to_string()),
            (
                "expiresAtNanos",
                expires_at
                    .duration_since(UNIX_EPOCH)
                    .map_err(|_| unverified("expiry"))?
                    .as_nanos()
                    .to_string(),
            ),
        ])
        .map(|(key, value)| (key.to_owned(), JsonValue::String(value)))
        .collect();
    let record = InsertRecord {
        id: id.clone(),
        fields,
    };
    let evidence = ProbeEvidence {
        runtime,
        version: version.to_owned(),
        binary_hash,
        binary_path,
        source_path: None,
        schema_hash: entry.schema_hash.clone().unwrap_or_default(),
        os,
        evidence_ref: id,
        observed_at: now,
        expires_at,
        admission_kind: None,
    };
    Ok((evidence, record))
}

#[cfg(test)]
#[path = "startup_probe_tests.rs"]
mod tests;
