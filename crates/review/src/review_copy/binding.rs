use super::*;
use crate::review_assign::instruction_files::{POLICY, require_policy};
use std::time::SystemTime;

pub(crate) fn task_timestamp(at: SystemTime) -> Result<JsonValue, WeftonError> {
    const MILLIS_PER_DAY: i128 = 86_400_000;
    let millis = match at.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i128,
        Err(error) => {
            let duration = error.duration();
            -(duration.as_nanos().div_ceil(1_000_000) as i128)
        }
    };
    let days = millis.div_euclid(MILLIS_PER_DAY);
    if !(-719_528..=2_932_896).contains(&days) {
        return Err(fail(
            ErrorCode::InvalidInput,
            "review clock time is out of range".into(),
            vec![("reason".into(), s("clock_invalid"))],
        ));
    }
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = month_index + if month_index < 10 { 3 } else { -9 };
    let year = year_of_era + era * 400 + i128::from(month <= 2);
    let time = millis.rem_euclid(MILLIS_PER_DAY);
    let (hour, minute, second, ms) = (
        time / 3_600_000,
        time / 60_000 % 60,
        time / 1000 % 60,
        time % 1000,
    );
    Ok(s(&format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z"
    )))
}

pub(crate) fn stage_audit(
    state: &Arc<dyn StatePorts>,
    action: &str,
    task_id: Option<&str>,
    reviewer: Option<&str>,
    reason: &str,
    extra: Vec<(String, JsonValue)>,
) -> Result<(), WeftonError> {
    let mut data = BTreeMap::new();
    if let Some(id) = task_id {
        data.insert("taskId".to_string(), s(id));
    }
    if let Some(agent) = reviewer {
        data.insert("reviewerAgentId".to_string(), s(agent));
    }
    data.insert("reason".to_string(), s(reason));
    for (key, value) in extra {
        data.insert(key, value);
    }
    let scope = match task_id {
        Some(id) => format!("task:{id}"),
        None => "project:review".to_string(),
    };
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system:wefton",
        action,
        &s(&scope),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

pub(crate) fn find_attachment(
    fields: &BTreeMap<String, JsonValue>,
    matches: impl Fn(&BTreeMap<String, JsonValue>) -> bool,
) -> Option<&BTreeMap<String, JsonValue>> {
    let object = crate::review_assign::lifecycle::fields;
    fields
        .get("reviewParts")
        .and_then(object)
        .filter(|_| crate::review::parts::parts_manifest_present(fields))
        .into_iter()
        .flat_map(|parts| parts.values())
        .filter_map(object)
        .filter_map(|part| part.get("copy"))
        .chain(fields.get("reviewCopy"))
        .filter_map(object)
        .find(|copy| matches(copy))
}

fn attached_task(
    store: &dyn wefton_state_ports::store::StorePort,
    copy: &ReviewCopy,
) -> Result<Option<(String, Option<String>)>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    const MAX_TASKS: usize = 50_000;
    let attached = |row: &StoredRecord| {
        matches!(
            row.fields.get("reviewCopy"),
            Some(JsonValue::Object(fields)) if matches!(
                fields.get("dir"), Some(JsonValue::String(dir)) if Path::new(dir) == copy.dir
            )
        )
    };
    let Bounded::Complete(records) =
        store.list_bounded("tasks", &attached, MAX_TASKS, MAX_TASKS)?
    else {
        return Err(scope_error());
    };
    Ok(records.into_iter().next().and_then(|row| {
        let JsonValue::Object(fields) = row.fields.get("reviewCopy")? else {
            return None;
        };
        Some((row.id, stored_string(fields, "reviewerAgentId")))
    }))
}

pub(super) fn audit_copy(
    copies: &ReviewCopies,
    action: &str,
    copy: &ReviewCopy,
    reason: &str,
    mut extra: Vec<(String, JsonValue)>,
) -> Result<(), WeftonError> {
    let (task, assigned_reviewer) = attached_task(owner_store(copies)?, copy)?
        .map_or((None, None), |(task, reviewer)| (Some(task), reviewer));
    let reviewer = assigned_reviewer.as_deref().or_else(|| {
        (!copy.reviewer_agent_id.is_empty()).then_some(copy.reviewer_agent_id.as_str())
    });
    extra.push(("projectId".into(), s(&copies._project_id)));
    extra.push(("copyDir".into(), s(&copy.dir.to_string_lossy())));
    stage_audit(
        &copies._state,
        action,
        task.as_deref(),
        reviewer,
        reason,
        extra,
    )
}

fn stored_string(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn stored_number(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    }
}

fn invalid_envelope() -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "Review copy envelope is invalid".to_string(),
        vec![],
    )
}

fn stored_identity(value: Option<&JsonValue>) -> EntryIdentity {
    let parsed = match value {
        Some(JsonValue::String(text)) => text.split_once(':').and_then(|(device, inode)| {
            let parsed_device = device.parse::<u64>().ok()?;
            let parsed_inode = inode.parse::<u64>().ok()?;
            if parsed_device.to_string() != device || parsed_inode.to_string() != inode {
                return None;
            }
            Some((parsed_device, parsed_inode))
        }),
        _ => None,
    };
    let (device, inode, kind) = match parsed {
        Some((device, inode)) => (device, inode, EntryKind::Directory),
        None => (0, 0, EntryKind::File),
    };
    EntryIdentity {
        device,
        inode,
        birth_time: SystemTime::UNIX_EPOCH,
        kind,
    }
}

pub(crate) fn parse_stored_copy(value: &JsonValue) -> Result<ReviewCopy, WeftonError> {
    let JsonValue::Object(fields) = value else {
        return Err(invalid_envelope());
    };
    let Some(dir) = stored_string(fields, "dir").filter(|dir| !dir.is_empty()) else {
        return Err(invalid_envelope());
    };
    let tmp_dir = stored_string(fields, "tmpDir").unwrap_or_default();
    let root_dir = stored_string(fields, "rootDir").unwrap_or_default();
    let reviewer_agent_id = stored_string(fields, "reviewerAgentId").unwrap_or_default();
    let report_revision = stored_number(fields, "reportRevision").unwrap_or(0);
    let isolation = match fields.get("isolation") {
        Some(JsonValue::Object(isolation)) => Some(isolation),
        _ => None,
    };
    let mut directories = Vec::new();
    if let Some(JsonValue::Array(entries)) = isolation.and_then(|value| value.get("directories")) {
        for entry in entries {
            let JsonValue::Object(entry_fields) = entry else {
                return Err(invalid_envelope());
            };
            let Some(path) = stored_string(entry_fields, "path") else {
                return Err(invalid_envelope());
            };
            directories.push(crate::review_isolation::IsolationDirectory {
                path: PathBuf::from(path),
                identity: stored_identity(entry_fields.get("identity")),
            });
        }
    }
    let mount = match isolation.and_then(|value| value.get("mount")) {
        Some(JsonValue::Object(mount)) => {
            match (stored_string(mount, "device"), stored_string(mount, "path")) {
                (Some(device), Some(path)) => {
                    Some(crate::review_isolation::MountCoordinate { device, path })
                }
                _ => None,
            }
        }
        _ => None,
    };
    let skipped_symlinks = match fields.get("skippedSymlinks") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(ReviewCopy {
        dir: PathBuf::from(dir),
        tmp_dir: PathBuf::from(tmp_dir),
        root_dir: PathBuf::from(root_dir),
        isolation: crate::review_isolation::ReviewIsolation {
            directories,
            source: PathBuf::from(
                isolation
                    .and_then(|value| stored_string(value, "source"))
                    .unwrap_or_default(),
            ),
            source_identity: stored_identity(
                isolation.and_then(|value| value.get("sourceIdentity")),
            ),
            mount,
        },
        created_at: SystemTime::UNIX_EPOCH,
        skipped_symlinks,
        left_out: match fields.get("leftOutLinks") {
            Some(JsonValue::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        },
        copied_bytes: stored_number(fields, "copiedBytes").unwrap_or(0),
        reviewer_agent_id,
        report_revision,
        patch_base: None,
    })
}

pub(crate) fn copy_from_descriptor(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    descriptor: &(String, Vec<String>),
    envelope: &Path,
) -> Result<ReviewCopy, WeftonError> {
    let mut directories = Vec::new();
    for directory in &descriptor.1 {
        directories.push(crate::review_isolation::IsolationDirectory {
            path: PathBuf::from(directory),
            identity: entry_identity(fs, Path::new(directory)).map_err(|_| replaced_envelope())?,
        });
    }
    Ok(ReviewCopy {
        dir: envelope.join("work").join("files"),
        tmp_dir: envelope.join("scratch").join("files"),
        root_dir: envelope.to_path_buf(),
        isolation: crate::review_isolation::ReviewIsolation {
            directories,
            source: PathBuf::new(),
            source_identity: EntryIdentity {
                device: 0,
                inode: 0,
                birth_time: SystemTime::UNIX_EPOCH,
                kind: EntryKind::Directory,
            },
            mount: None,
        },
        created_at: SystemTime::UNIX_EPOCH,
        skipped_symlinks: Vec::new(),
        left_out: Vec::new(),
        copied_bytes: 0,
        reviewer_agent_id: String::new(),
        report_revision: 0,
        patch_base: None,
    })
}

pub(super) fn empty_copy(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    envelope: &Path,
) -> Result<ReviewCopy, WeftonError> {
    let mut copy = copy_from_descriptor(fs, &(String::new(), Vec::new()), envelope)?;
    copy.root_dir = envelope.to_path_buf();
    Ok(copy)
}

pub(crate) const COLLECTION: &str = "review_copy_bindings";

pub(super) struct PendingBinding {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) version: u64,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: String,
    kept: bool,
}

impl Drop for PendingBinding {
    fn drop(&mut self) {
        // A copy that never committed leaves no `preparing` row: the row is
        // removed unless the copy took it over. Best effort; the sweeper
        // takes rows a dead process left.
        if self.kept {
            return;
        }
        if let Ok(store) = self.state.project_store(&self.project) {
            let _ = store.delete(COLLECTION, &self.id, Some(self.version));
        }
    }
}

pub(crate) fn binding_id(project: &str, name: &str) -> String {
    let mut bytes = Vec::new();
    for value in [project, name] {
        bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

pub(super) fn identity_value(identity: &EntryIdentity) -> JsonValue {
    let mut fields = BTreeMap::new();
    fields.insert(
        "device".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(identity.device)),
    );
    fields.insert(
        "inode".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(identity.inode)),
    );
    let (sign, duration) = match identity.birth_time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => ("+", duration),
        Err(error) => ("-", error.duration()),
    };
    fields.insert(
        "birth_time".to_string(),
        s(&format!(
            "{sign}{}:{}",
            duration.as_secs(),
            duration.subsec_nanos()
        )),
    );
    fields.insert(
        "kind".to_string(),
        s(match &identity.kind {
            EntryKind::Directory => "directory",
            EntryKind::File => "file",
        }),
    );
    JsonValue::Object(fields)
}

#[cfg(target_os = "linux")]
pub(super) fn lock_scratch(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
    bound: &StoredRecord,
) -> Result<wefton_state_ports::filesystem::ScratchLock, WeftonError> {
    let scratch = super::acquire_directory(fs, path)?;
    if bound.fields.get("scratch_identity") != Some(&identity_value(&scratch.identity())) {
        return Err(changed_source());
    }
    let lock = scratch.lock_review_scratch()?;
    scratch.close()?;
    Ok(lock)
}

pub(crate) fn guard_stale_copy(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
    identity: &EntryIdentity,
    copy: Option<&ReviewCopy>,
    bound: Option<&StoredRecord>,
) -> Result<Option<wefton_state_ports::filesystem::ScratchLock>, WeftonError> {
    if copy.is_some_and(|copy| {
        !copy.isolation.directories.iter().any(|dir| {
            super::ordinary_path(&dir.path) == super::ordinary_path(path)
                && dir.identity == *identity
        })
    }) {
        return Err(replaced_envelope());
    }
    let Some(bound) = bound.filter(|row| {
        matches!(
            row.fields.get("state"), Some(JsonValue::String(state)) if state == "active"
        )
    }) else {
        return Ok(None);
    };
    if bound.fields.get("envelope_identity") != Some(&identity_value(identity)) {
        return Err(replaced_envelope());
    }
    #[cfg(target_os = "linux")]
    if bound.fields.contains_key(super::restart::TURN) {
        let envelope = super::acquire_directory(fs, path)?;
        if envelope.identity() != *identity {
            return Err(replaced_envelope());
        }
        // A previous removal may have already removed the lock or its
        // parent. Both live outside the guest's writable scratch directory.
        let lock_exists = envelope.stat(Path::new("scratch"))?.is_some()
            && envelope.stat(Path::new("scratch/files"))?.is_some()
            && envelope.stat(Path::new("scratch/turn.lock"))?.is_some();
        let lock = lock_exists
            .then(|| lock_scratch(fs, &path.join("scratch/files"), bound))
            .transpose()?;
        envelope.close()?;
        return Ok(lock);
    }
    let _ = fs;
    Ok(None)
}

pub(crate) fn owner_store(
    copies: &ReviewCopies,
) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
    if copies._project_id.trim().is_empty() {
        return Err(scope_error());
    }
    copies
        ._state
        .project_store(&copies._project_id)
        .map_err(|_| scope_error())
}

pub(super) fn reserve_binding(
    copies: &ReviewCopies,
    request: &CreateCopyRequest,
    root: &EntryIdentity,
    native: bool,
    fingerprint: &str,
) -> Result<PendingBinding, WeftonError> {
    let store = owner_store(copies)?;
    // The envelope is created exclusively below. A fresh opaque suffix
    // avoids a second database reservation outside the project transaction.
    let id = wefton_foundation::core_ids::new_id("copy")?;
    let suffix = wefton_foundation::core_ids::opaque_id_text(&id)
        .rsplit_once('_')
        .ok_or_else(changed_source)?
        .1;
    let next = u64::from_str_radix(&suffix[..16], 16).map_err(|_| changed_source())?;
    let prefix = if native {
        super::NATIVE_REVIEW_COPY_PREFIX
    } else {
        "isolated-review-"
    };
    let name = format!("{prefix}{next:016x}");
    let id = binding_id(&copies._project_id, &name);
    let mut fields = BTreeMap::new();
    fields.insert("project_id".to_string(), s(&copies._project_id));
    fields.insert("task_id".to_string(), s(&request.task_id));
    fields.insert("copy_id".to_string(), s(&name));
    fields.insert("envelope_name".to_string(), s(&name));
    fields.insert(
        "sequence".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(next)),
    );
    fields.insert("state".to_string(), s("preparing"));
    fields.insert(POLICY.into(), s(fingerprint));
    fields.insert("data_root_identity".to_string(), identity_value(root));
    // The copy's clock, not the wall: tests pin the clock, so two runs agree.
    let prepared_at_ms = copies
        ._clock
        .now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|age| age.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    fields.insert(
        "prepared_at_ms".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(prepared_at_ms)),
    );
    let committed = store.insert(
        COLLECTION,
        &wefton_state_ports::store::InsertRecord {
            id: id.clone(),
            fields,
        },
    )?;
    Ok(PendingBinding {
        id,
        name,
        version: committed.value.version,
        state: copies._state.clone(),
        project: copies._project_id.clone(),
        kept: false,
    })
}

pub(super) fn commit_binding(
    copies: &ReviewCopies,
    pending: &mut PendingBinding,
    copy: &ReviewCopy,
    copy_identity: &EntryIdentity,
    descriptor: &str,
    oid: Option<&str>,
    request_id: Option<&str>,
) -> Result<(), WeftonError> {
    let store = owner_store(copies)?;
    let parent = copy
        .isolation
        .directories
        .first()
        .ok_or_else(changed_source)?;
    let envelope = copy
        .isolation
        .directories
        .get(1)
        .ok_or_else(changed_source)?;
    let data_root = copy
        .root_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(changed_source)?;
    let fs = copies._state.filesystem();
    if entry_identity(fs, &copy.dir)? != *copy_identity {
        return Err(wefton_state_ports::filesystem::PathRefusal::Changed.at(&copy.dir));
    }
    let scratch_identity = entry_identity(fs, &copy.tmp_dir)?;
    let mut update = |record: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
        record.fields.insert("state".to_string(), s("active"));
        record
            .fields
            .insert("instruction_projection".into(), JsonValue::Bool(true));
        if let (Some(oid), Some(request_id)) = (oid, request_id) {
            record.fields.insert("reviewed_oid".into(), s(oid));
            record.fields.insert("request_id".into(), s(request_id));
        }
        record
            .fields
            .insert("data_root".to_string(), s(&data_root.to_string_lossy()));
        record.fields.insert(
            "review_copies_identity".to_string(),
            identity_value(&parent.identity),
        );
        record.fields.insert(
            "envelope_identity".to_string(),
            identity_value(&envelope.identity),
        );
        record
            .fields
            .insert("scratch_identity".into(), identity_value(&scratch_identity));
        record
            .fields
            .insert("copy_identity".into(), identity_value(copy_identity));
        record
            .fields
            .insert("reviewer_agent_id".to_string(), s(&copy.reviewer_agent_id));
        record.fields.insert(
            "report_revision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(copy.report_revision)),
        );
        record
            .fields
            .insert("descriptor".to_string(), s(descriptor));
        record
            .fields
            .insert("root_dir".to_string(), s(&copy.root_dir.to_string_lossy()));
        record
            .fields
            .insert("copy_dir".to_string(), s(&copy.dir.to_string_lossy()));
        record
            .fields
            .insert("tmp_dir".to_string(), s(&copy.tmp_dir.to_string_lossy()));
        record.fields.insert(
            "source".to_string(),
            s(&copy.isolation.source.to_string_lossy()),
        );
        record.fields.insert(
            "source_identity".to_string(),
            identity_value(&copy.isolation.source_identity),
        );
        record
            .fields
            .insert("layout".to_string(), s("work/files;scratch/files"));
        record
            .fields
            .insert("retained".to_string(), JsonValue::Null);
        #[cfg(windows)]
        if copy.isolation.directories.len() == 4
            && pending.name.starts_with(NATIVE_REVIEW_COPY_PREFIX)
        {
            record
                .fields
                .insert(windows_run::PHASE.into(), s("unstarted"));
        }
        let directories = copy
            .isolation
            .directories
            .iter()
            .map(|directory| {
                let mut fields = BTreeMap::new();
                fields.insert("path".to_string(), s(&directory.path.to_string_lossy()));
                fields.insert("identity".to_string(), identity_value(&directory.identity));
                JsonValue::Object(fields)
            })
            .collect();
        record.fields.insert(
            "isolation_directories".to_string(),
            JsonValue::Array(directories),
        );
        Ok(None)
    };
    store.update(COLLECTION, &pending.id, Some(pending.version), &mut update)?;
    pending.kept = true;
    Ok(())
}

pub(super) fn verify_launch_binding(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    copy: &ReviewCopy,
    request: Option<&str>,
) -> Result<EntryIdentity, WeftonError> {
    let (source, _binding) = verify_copy_binding(state, project, task, copy, request)?;
    require_policy(
        &state.filesystem().bound_data_root()?,
        stored_string(&_binding.fields, POLICY).as_deref(),
    )?;
    #[cfg(target_os = "linux")]
    for (field, path) in [
        ("copy_identity", &copy.dir),
        ("scratch_identity", &copy.tmp_dir),
    ] {
        let directory = super::acquire_directory(state.filesystem(), path).map_err(|error| {
            if error.code == ErrorCode::NotFound {
                wefton_state_ports::filesystem::PathRefusal::Changed.at(path)
            } else {
                error
            }
        })?;
        if _binding.fields.get(field) != Some(&identity_value(&directory.identity())) {
            return Err(wefton_state_ports::filesystem::PathRefusal::Changed.at(path));
        }
        directory.verify_private_root()?;
        directory.close()?;
    }
    Ok(source)
}

/// Verify the host-owned binding and envelope independently of the two
/// directories that were writable by the guest.
pub(super) fn verify_copy_binding(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    copy: &ReviewCopy,
    request: Option<&str>,
) -> Result<(EntryIdentity, StoredRecord), WeftonError> {
    let refusal = changed_source;
    let fs = state.filesystem();
    let data_root = fs.bound_data_root()?;
    let copies_root = data_root.join("review-copies");
    let name = copy
        .root_dir
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| value.starts_with("isolated-review-"))
        .ok_or_else(refusal)?;
    let ordinary_root = ordinary_path(&copy.root_dir);
    if ordinary_root.parent() != Some(ordinary_path(&copies_root).as_path())
        || ordinary_path(&copy.dir) != ordinary_root.join("work/files")
        || ordinary_path(&copy.tmp_dir) != ordinary_root.join("scratch/files")
    {
        return Err(refusal());
    }
    let store = state.project_store(project)?;
    let row = store
        .get(COLLECTION, &binding_id(project, name))?
        .ok_or_else(refusal)?;
    let fields = &row.fields;
    if request.is_some_and(|id| stored_string(fields, "request_id").as_deref() != Some(id)) {
        return Err(refusal());
    }
    if fields.get("instruction_projection") != Some(&JsonValue::Bool(true)) {
        return Err(super::instructions::refused());
    }
    let ordinary_data_root = ordinary_path(&data_root);
    for (field, expected) in [
        ("state", Some("active")),
        ("project_id", Some(project)),
        ("task_id", Some(task)),
        ("reviewer_agent_id", Some(copy.reviewer_agent_id.as_str())),
        ("data_root", ordinary_data_root.to_str()),
        ("root_dir", copy.root_dir.to_str()),
        ("copy_dir", copy.dir.to_str()),
        ("tmp_dir", copy.tmp_dir.to_str()),
        ("source", copy.isolation.source.to_str()),
    ] {
        if expected.is_none() || stored_string(fields, field).as_deref() != expected {
            return Err(refusal());
        }
    }
    use wefton_state_ports::filesystem::PathRefusal;
    let checked_path_error = |path: &Path, error: WeftonError| {
        if error.code == ErrorCode::NotFound {
            PathRefusal::Changed.at(path)
        } else {
            error
        }
    };
    for (field, path) in [
        ("data_root_identity", data_root.as_path()),
        ("review_copies_identity", copies_root.as_path()),
    ] {
        let identity = entry_identity(fs, path).map_err(|error| checked_path_error(path, error))?;
        if fields.get(field) != Some(&identity_value(&identity)) {
            return Err(PathRefusal::Changed.at(path));
        }
    }
    let source_path = &copy.isolation.source;
    let source =
        entry_identity(fs, source_path).map_err(|error| checked_path_error(source_path, error))?;
    let attached = &copy.isolation.source_identity;
    if stored_number(fields, "report_revision") != Some(copy.report_revision)
        || attached.kind != EntryKind::Directory
    {
        return Err(refusal());
    }
    if fields.get("source_identity") != Some(&identity_value(&source))
        || (attached.device, attached.inode) != (source.device, source.inode)
    {
        return Err(PathRefusal::Changed.at(&copy.isolation.source));
    }
    let boundary = super::acquire_directory(fs, &copy.root_dir)
        .map_err(|error| checked_path_error(&copy.root_dir, error))?;
    if fields.get("envelope_identity") != Some(&identity_value(&boundary.identity())) {
        boundary.close()?;
        return Err(PathRefusal::Changed.at(&copy.root_dir));
    }
    let descriptor = boundary.read_bounded(Path::new(super::DESCRIPTOR_NAME), 64 * 1024);
    boundary.close()?;
    let descriptor_path = copy.root_dir.join(super::DESCRIPTOR_NAME);
    let descriptor = descriptor.map_err(|error| checked_path_error(&descriptor_path, error))?;
    if descriptor
        != stored_string(fields, "descriptor")
            .ok_or_else(refusal)?
            .as_bytes()
    {
        return Err(PathRefusal::Changed.at(&descriptor_path));
    }
    super::validate_descriptor_bytes(fs, &copy.root_dir, &descriptor)?;
    Ok((source, row))
}

/// Standalone create_review_copy binds a filtered directory without
/// a task packet. Only assignment bindings can authorize an excerpt.
pub(super) fn projection_current(
    bound: &StoredRecord,
    task: &StoredRecord,
    fingerprint: &str,
) -> bool {
    use crate::review_assign::lifecycle::string;
    string(&bound.fields, POLICY) == Some(fingerprint)
        && if bound.fields.contains_key("request_id") {
            string(&task.fields, POLICY) == Some(fingerprint)
        } else {
            !task.fields.contains_key("diffText")
        }
}

pub(crate) fn matches_policy(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    value: &JsonValue,
    fingerprint: &str,
) -> bool {
    let Ok(copy) = parse_stored_copy(value) else {
        return false;
    };
    let Some(name) = copy.root_dir.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    store
        .get(COLLECTION, &binding_id(project, name))
        .ok()
        .flatten()
        .is_some_and(|row| row.fields.get(POLICY) == Some(&s(fingerprint)))
}

pub(crate) fn reviewed_oid_for_copy(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    copy_value: &JsonValue,
    reviewer: &str,
    revision: u64,
    request_id: &str,
) -> Result<Option<String>, WeftonError> {
    use crate::review_assign::lifecycle::string;
    let Some(project) = string(&task.fields, "projectId") else {
        return Ok(None);
    };
    let Ok(copy) = parse_stored_copy(copy_value) else {
        return Ok(None);
    };
    let Some(name) = copy.root_dir.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    let Some(row) = store.get(COLLECTION, &binding_id(project, name))? else {
        return Ok(None);
    };
    for (key, expected) in [
        ("state", Some("active")),
        ("project_id", Some(project)),
        ("task_id", Some(task.id.as_str())),
        ("copy_id", Some(name)),
        ("copy_dir", copy.dir.to_str()),
        ("root_dir", copy.root_dir.to_str()),
        ("reviewer_agent_id", Some(reviewer)),
        ("request_id", Some(request_id)),
    ] {
        if expected.is_none() || string(&row.fields, key) != expected {
            return Ok(None);
        }
    }
    if copy.reviewer_agent_id != reviewer
        || copy.report_revision != revision
        || stored_number(&row.fields, "report_revision") != Some(revision)
    {
        return Ok(None);
    }
    Ok(string(&row.fields, "reviewed_oid")
        .filter(|oid| oid.len() == 40 && oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase))
}

pub(crate) fn reviewed_oid(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    reviewer: &str,
    revision: u64,
    request_id: &str,
) -> Result<Option<String>, WeftonError> {
    let Some(copy_value) = task.fields.get("reviewCopy") else {
        return Ok(None);
    };
    reviewed_oid_for_copy(store, task, copy_value, reviewer, revision, request_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_stored_identity_decodes_to_file() {
        let value = JsonValue::Object(BTreeMap::from([
            ("dir".to_string(), JsonValue::String("/copy".to_string())),
            (
                "isolation".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "sourceIdentity".to_string(),
                    JsonValue::String("not-an-identity".to_string()),
                )])),
            ),
        ]));
        let identity = parse_stored_copy(&value)
            .expect("malformed identity must decode")
            .isolation
            .source_identity;
        assert_eq!(identity.device, 0);
        assert_eq!(identity.inode, 0);
        assert_eq!(identity.kind, EntryKind::File);
        assert_eq!(identity.birth_time, SystemTime::UNIX_EPOCH);
    }
}
