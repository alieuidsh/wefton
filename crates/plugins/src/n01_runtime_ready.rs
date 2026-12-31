use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;
use wefton_contracts::proto_vocab::PluginState;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemBoundary, FilesystemPort,
};
use wefton_state_ports::store::{AdvisoryLock, StatePorts, default_lock_options};

const OWNER: &str = "n01-runtime-ready";

pub struct ReadyRuntime<'a> {
    pub id: &'a str,
    pub plugin_version: &'a str,
    pub binary_path: &'a str,
    pub digest: &'a str,
    pub manifest: &'a JsonValue,
    pub actor: &'a str,
    pub tested_at: SystemTime,
    pub data_dir_identity: &'a str,
    pub schema_hash: Option<&'a str>,
    /// The file the ready copy was verified from, when the runtime runs
    /// from a private snapshot: the installer re-admits this source, not
    /// the stale snapshot, and tells our fetch from a user binary by it.
    pub source_path: Option<&'a str>,
    /// The caller supplies the sandbox verdict: this crate never reads the
    /// process environment, so a person inside a sandbox cannot mark ready.
    pub outside_sandbox: bool,
}

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn invalid(reason: &str) -> WeftonError {
    error(
        ErrorCode::InvalidInput,
        &format!("runtime ready record refused: {reason}"),
    )
}

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

fn text_of<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match field(value, key) {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn validate(runtime: &ReadyRuntime<'_>) -> Result<u64, WeftonError> {
    // A person outside every sandbox marks runtimes ready. The
    // maintenance installer records its own system actor when it
    // re-admits an already-setup runtime; every other path to this
    // record (setup admission, community add) requires a human before
    // it gets here.
    let human = runtime
        .actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.trim().is_empty());
    if !(runtime.outside_sandbox && (human || runtime.actor == "system:maintenance")) {
        return Err(error(
            ErrorCode::ApprovalRequired,
            "runtime ready record needs a human actor",
        ));
    }
    for (name, value) in [
        ("id", runtime.id),
        ("plugin_version", runtime.plugin_version),
        ("binary_path", runtime.binary_path),
        ("digest", runtime.digest),
    ] {
        if value.trim().is_empty() {
            return Err(invalid(&format!("{name} is empty")));
        }
    }
    if !matches!(runtime.manifest, JsonValue::Object(_))
        || text_of(runtime.manifest, "kind") != Some("AgentRuntimePlugin")
    {
        return Err(invalid("manifest kind is not AgentRuntimePlugin"));
    }
    let metadata_id = field(runtime.manifest, "metadata").and_then(|meta| text_of(meta, "id"));
    if metadata_id != Some(runtime.id) {
        return Err(invalid(
            "manifest metadata.id does not match the runtime id",
        ));
    }
    runtime
        .tested_at
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|_| invalid("probe time is before the epoch"))
}

pub(crate) fn ensure_runtimes_dir(fs: &dyn FilesystemPort) -> Result<(), WeftonError> {
    let root = fs.bound_data_root()?;
    let pin = fs.checked_path(&root, false)?;
    let identity = pin
        .identity()
        .ok_or_else(|| error(ErrorCode::NotFound, "data directory not found"))?;
    pin.check()?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: identity,
    })?;
    pin.close()?;
    match boundary.stat(Path::new("runtimes"))? {
        Some(found) if found.kind == EntryKind::Directory => {
            boundary.restrict_directory_to_owner(Path::new("runtimes"))
        }
        Some(_) => Err(error(
            ErrorCode::IntegrityFailure,
            "runtimes is not a directory",
        )),
        None => boundary
            .create_private_directory(Path::new("runtimes"))
            .map(|_| ()),
    }
}

fn existing_state(fs: &dyn FilesystemPort, id: &str) -> Result<Option<PluginState>, WeftonError> {
    Ok(crate::registry::n01_registry_file::inventory(fs)?
        .into_iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.state))
}

fn check_chain(from: Option<PluginState>) -> Result<(), WeftonError> {
    use wefton_plugin_rules::manifest::assert_transition;
    match from {
        Some(PluginState::Ready) => Ok(()),
        Some(PluginState::Probed) => assert_transition(PluginState::Probed, PluginState::Ready),
        Some(state) => {
            assert_transition(state, PluginState::Probed)?;
            assert_transition(PluginState::Probed, PluginState::Ready)
        }
        None => {
            assert_transition(PluginState::Installed, PluginState::Probed)?;
            assert_transition(PluginState::Probed, PluginState::Ready)
        }
    }
}

fn build_entry(runtime: &ReadyRuntime<'_>, tested_secs: u64) -> JsonValue {
    let JsonValue::Object(manifest) = runtime.manifest else {
        return JsonValue::Null;
    };
    let text = |value: &str| JsonValue::String(value.to_string());
    let mut entry = manifest.clone();
    entry.insert("id".into(), text(runtime.id));
    entry.insert("state".into(), text("READY"));
    entry.insert("path".into(), text(runtime.binary_path));
    entry.insert("plugin_version".into(), text(runtime.plugin_version));
    entry.insert("digest".into(), text(runtime.digest));
    entry.insert("serve".into(), JsonValue::Bool(false));
    entry.insert("fixture".into(), JsonValue::Bool(false));
    entry.insert(
        "version_argv".into(),
        JsonValue::Array(vec![text(runtime.binary_path), text("--version")]),
    );
    entry.insert("data_dir_identity".into(), text(runtime.data_dir_identity));
    if let Some(schema_hash) = runtime.schema_hash {
        entry.insert("schema_hash".into(), text(schema_hash));
    }
    if let Some(source_path) = runtime.source_path {
        entry.insert("source_path".into(), text(source_path));
    }
    entry.insert("approved_by".into(), text(runtime.actor));
    entry.insert("probed_by".into(), text(runtime.actor));
    entry.insert(
        "probed_at_unix".into(),
        JsonValue::Number(JsonNumber::Unsigned(tested_secs)),
    );
    entry.insert("report_tested_at".into(), text(&tested_secs.to_string()));
    entry.insert("report_status".into(), text("UNVERIFIED"));
    JsonValue::Object(entry)
}

fn upsert(entries: &mut Vec<JsonValue>, id: &str, entry: JsonValue) {
    match entries
        .iter_mut()
        .find(|existing| text_of(existing, "id") == Some(id))
    {
        Some(slot) => *slot = entry,
        None => entries.push(entry),
    }
}

fn write(boundary: &dyn FilesystemBoundary, entries: &[JsonValue]) -> Result<(), WeftonError> {
    let registry = Path::new("registry.json");
    let stage = Path::new("ready.tmp");
    // The registry lock excludes another writer. A dead writer may have
    // left a partial stage, even though the old registry is still current.
    if let Some(identity) = boundary.stat(stage)? {
        if identity.kind != EntryKind::File {
            return Err(invalid("the ready stage is not a file"));
        }
        boundary.acquire_owned(stage, &identity, OWNER)?.remove()?;
    }
    let mut destination = match boundary.stat(registry)? {
        Some(identity) => boundary.acquire_owned(registry, &identity, OWNER)?,
        None => boundary.new_child_destination(registry)?,
    };
    crate::registry::n01_registry_file::save(boundary, &mut *destination, stage, entries)
}

/// The one lock over `runtimes/registry.json`. Whoever marks a runtime ready or
/// takes a mark back holds it from the first read to the last write.
pub fn lock_registry(state: &dyn StatePorts) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
    ensure_runtimes_dir(state.filesystem())?;
    state
        .store()
        .acquire_file_lock(Path::new("runtimes/registry.lock"), &default_lock_options())
}

/// The caller holds [`lock_registry`].
pub fn mark_ready(fs: &dyn FilesystemPort, runtime: &ReadyRuntime<'_>) -> Result<(), WeftonError> {
    let tested_secs = validate(runtime)?;
    ensure_runtimes_dir(fs)?;
    let boundary = crate::registry::n01_registry_file::open_data_registry(fs)?;
    let mut entries = match boundary.stat(Path::new("registry.json"))? {
        Some(_) => crate::registry::n01_registry_file::load(boundary.as_ref())?,
        None => Vec::new(),
    };
    check_chain(existing_state(fs, runtime.id)?)?;
    upsert(&mut entries, runtime.id, build_entry(runtime, tested_secs));
    write(boundary.as_ref(), &entries)
}
