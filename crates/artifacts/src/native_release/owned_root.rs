use super::*;
pub(super) struct OwnedNativeRoot {
    pub(super) path: std::path::PathBuf,
    pub(super) identity: wefton_state_ports::filesystem::EntryIdentity,
}

fn owned_root_record_missing(field: &str) -> wefton_foundation::core_error::WeftonError {
    native_refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "native_root_record_invalid",
        &format!("owned runtimes root record is missing field \"{field}\""),
    )
}

fn owned_root_record_invalid(field: &str) -> wefton_foundation::core_error::WeftonError {
    native_refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "native_root_record_invalid",
        &format!("owned runtimes root record field \"{field}\" has an invalid value"),
    )
}

fn owned_root_string(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    field: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    match fields.get(field) {
        None => Err(owned_root_record_missing(field)),
        Some(wefton_foundation::core_error::JsonValue::String(text)) => Ok(text.clone()),
        Some(_) => Err(owned_root_record_invalid(field)),
    }
}

fn owned_root_object(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    field: &str,
) -> Result<
    std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    wefton_foundation::core_error::WeftonError,
> {
    match fields.get(field) {
        None => Err(owned_root_record_missing(field)),
        Some(wefton_foundation::core_error::JsonValue::Object(object)) => Ok(object.clone()),
        Some(_) => Err(owned_root_record_invalid(field)),
    }
}

fn scoped_missing(outer: &str, name: &str) -> wefton_foundation::core_error::WeftonError {
    owned_root_record_missing(&format!("{outer}.{name}"))
}

fn scoped_invalid(outer: &str, name: &str) -> wefton_foundation::core_error::WeftonError {
    owned_root_record_invalid(&format!("{outer}.{name}"))
}

fn child_string(
    object: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    outer: &str,
    name: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    match object.get(name) {
        None => Err(scoped_missing(outer, name)),
        Some(wefton_foundation::core_error::JsonValue::String(text)) => Ok(text.clone()),
        Some(_) => Err(scoped_invalid(outer, name)),
    }
}

fn child_number(
    object: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    outer: &str,
    name: &str,
) -> Result<i64, wefton_foundation::core_error::WeftonError> {
    match object.get(name) {
        None => Err(scoped_missing(outer, name)),
        Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(value),
        )) => i64::try_from(*value).map_err(|_| scoped_invalid(outer, name)),
        Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(value),
        )) => Ok(*value),
        Some(_) => Err(scoped_invalid(outer, name)),
    }
}

fn child_object(
    object: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    outer: &str,
    name: &str,
) -> Result<
    std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    wefton_foundation::core_error::WeftonError,
> {
    match object.get(name) {
        None => Err(scoped_missing(outer, name)),
        Some(wefton_foundation::core_error::JsonValue::Object(nested)) => Ok(nested.clone()),
        Some(_) => Err(scoped_invalid(outer, name)),
    }
}

fn child_unsigned(
    object: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    outer: &str,
    name: &str,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    match object.get(name) {
        None => Err(scoped_missing(outer, name)),
        Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(value),
        )) => Ok(*value),
        Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(value),
        )) => u64::try_from(*value).map_err(|_| scoped_invalid(outer, name)),
        Some(_) => Err(scoped_invalid(outer, name)),
    }
}

fn owned_root_birth_time(
    identity: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
    const OUTER: &str = "entry_identity.birth_time";
    let object = child_object(identity, "entry_identity", "birth_time")?;
    let secs = child_number(&object, OUTER, "secs")?;
    let nanos = child_unsigned(&object, OUTER, "nanos")?;
    if nanos >= 1_000_000_000 {
        return Err(owned_root_record_invalid(OUTER));
    }
    let total = secs as i128 * 1_000_000_000 + nanos as i128;
    let magnitude = total.unsigned_abs();
    let duration = std::time::Duration::new(
        u64::try_from(magnitude / 1_000_000_000).map_err(|_| owned_root_record_invalid(OUTER))?,
        (magnitude % 1_000_000_000) as u32,
    );
    if total >= 0 {
        std::time::UNIX_EPOCH
            .checked_add(duration)
            .ok_or_else(|| owned_root_record_invalid(OUTER))
    } else {
        std::time::UNIX_EPOCH
            .checked_sub(duration)
            .ok_or_else(|| owned_root_record_invalid(OUTER))
    }
}

fn owned_root_entry_identity(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<wefton_state_ports::filesystem::EntryIdentity, wefton_foundation::core_error::WeftonError>
{
    const OUTER: &str = "entry_identity";
    let object = owned_root_object(fields, OUTER)?;
    let device = child_unsigned(&object, OUTER, "device")?;
    let inode = child_unsigned(&object, OUTER, "inode")?;
    let birth_time = owned_root_birth_time(&object)?;
    let kind = match object.get("kind") {
        None => {
            return Err(scoped_missing(OUTER, "kind"));
        }
        Some(wefton_foundation::core_error::JsonValue::String(kind)) if kind == "file" => {
            wefton_state_ports::filesystem::EntryKind::File
        }
        Some(wefton_foundation::core_error::JsonValue::String(kind)) if kind == "directory" => {
            wefton_state_ports::filesystem::EntryKind::Directory
        }
        Some(_) => {
            return Err(scoped_invalid(OUTER, "kind"));
        }
    };
    Ok(wefton_state_ports::filesystem::EntryIdentity {
        device,
        inode,
        birth_time,
        kind,
    })
}

fn owned_root_platform_scope(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<
    wefton_contracts::platform_records::PlatformScope,
    wefton_foundation::core_error::WeftonError,
> {
    const OUTER: &str = "platform_scope";
    let object = owned_root_object(fields, OUTER)?;
    let project_id = match object.get("project_id") {
        None => return Err(scoped_missing(OUTER, "project_id")),
        Some(wefton_foundation::core_error::JsonValue::Null) => None,
        Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.clone()),
        Some(_) => return Err(scoped_invalid(OUTER, "project_id")),
    };
    Ok(wefton_contracts::platform_records::PlatformScope {
        os: child_string(&object, OUTER, "os")?,
        user_identity: child_string(&object, OUTER, "user_identity")?,
        data_dir_identity: child_string(&object, OUTER, "data_dir_identity")?,
        project_id,
    })
}

fn birth_time_to_json(
    birth_time: &std::time::SystemTime,
) -> Result<
    std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    wefton_foundation::core_error::WeftonError,
> {
    const NANOS_PER_SEC: i128 = 1_000_000_000;
    let total_nanos: i128 = match birth_time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => i128::try_from(duration.as_nanos())
            .map_err(|_| owned_root_record_invalid("entry_identity.birth_time"))?,
        Err(error) => -i128::try_from(error.duration().as_nanos())
            .map_err(|_| owned_root_record_invalid("entry_identity.birth_time"))?,
    };
    let secs = total_nanos.div_euclid(NANOS_PER_SEC);
    let nanos = total_nanos.rem_euclid(NANOS_PER_SEC);
    let secs =
        i64::try_from(secs).map_err(|_| owned_root_record_invalid("entry_identity.birth_time"))?;
    let nanos =
        u64::try_from(nanos).map_err(|_| owned_root_record_invalid("entry_identity.birth_time"))?;
    Ok(std::collections::BTreeMap::from([
        (
            "secs".to_string(),
            wefton_foundation::core_error::JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::from_i64(secs),
            ),
        ),
        (
            "nanos".to_string(),
            wefton_foundation::core_error::JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(nanos),
            ),
        ),
    ]))
}

fn entry_identity_to_json(
    identity: &wefton_state_ports::filesystem::EntryIdentity,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_foundation::core_error::JsonValue::Object(
        std::collections::BTreeMap::from([
            (
                "device".to_string(),
                wefton_foundation::core_error::JsonValue::Number(
                    wefton_foundation::core_error::JsonNumber::Unsigned(identity.device),
                ),
            ),
            (
                "inode".to_string(),
                wefton_foundation::core_error::JsonValue::Number(
                    wefton_foundation::core_error::JsonNumber::Unsigned(identity.inode),
                ),
            ),
            (
                "birth_time".to_string(),
                wefton_foundation::core_error::JsonValue::Object(birth_time_to_json(
                    &identity.birth_time,
                )?),
            ),
            (
                "kind".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    match identity.kind {
                        wefton_state_ports::filesystem::EntryKind::File => "file",
                        wefton_state_ports::filesystem::EntryKind::Directory => "directory",
                    }
                    .to_string(),
                ),
            ),
        ]),
    ))
}

fn platform_scope_to_json(
    scope: &wefton_contracts::platform_records::PlatformScope,
) -> wefton_foundation::core_error::JsonValue {
    wefton_foundation::core_error::JsonValue::Object(std::collections::BTreeMap::from([
        (
            "os".to_string(),
            wefton_foundation::core_error::JsonValue::String(scope.os.clone()),
        ),
        (
            "user_identity".to_string(),
            wefton_foundation::core_error::JsonValue::String(scope.user_identity.clone()),
        ),
        (
            "data_dir_identity".to_string(),
            wefton_foundation::core_error::JsonValue::String(scope.data_dir_identity.clone()),
        ),
        (
            "project_id".to_string(),
            match &scope.project_id {
                Some(project_id) => {
                    wefton_foundation::core_error::JsonValue::String(project_id.clone())
                }
                None => wefton_foundation::core_error::JsonValue::Null,
            },
        ),
    ]))
}

pub fn register_native_owned_root(
    state: &dyn wefton_state_ports::store::StatePorts,
    path: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if !path.is_absolute() {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_root_record_invalid",
            "owned runtimes root path must be absolute",
        ));
    }
    let path_text = path
        .to_str()
        .ok_or_else(|| owned_root_record_invalid("path"))?;
    let pinned = state.filesystem().checked_path(path, false)?;
    pinned.check()?;
    let identity = pinned.identity().ok_or_else(|| {
        native_refusal(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "native_stage_root_missing",
            "owned runtimes root is missing",
        )
    })?;
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_root_record_invalid",
            "owned runtimes root must be a directory",
        ));
    }
    let scope = state.filesystem().current_host_scope()?;
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        "path".to_string(),
        wefton_foundation::core_error::JsonValue::String(path_text.to_string()),
    );
    fields.insert(
        "entry_identity".to_string(),
        entry_identity_to_json(&identity)?,
    );
    fields.insert("platform_scope".to_string(), platform_scope_to_json(&scope));
    state.store().insert(
        NATIVE_RUNTIMES_COLLECTION,
        &wefton_state_ports::store::InsertRecord {
            id: OWNED_ROOT_RECORD_ID.to_string(),
            fields,
        },
    )?;
    Ok(())
}

pub(super) fn owned_runtimes_root(
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<OwnedNativeRoot, wefton_foundation::core_error::WeftonError> {
    let record = state
        .store()
        .get(NATIVE_RUNTIMES_COLLECTION, OWNED_ROOT_RECORD_ID)?;
    let Some(record) = record else {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "native_stage_root_missing",
            "owned runtimes root is not configured",
        ));
    };
    let path = owned_root_string(&record.fields, "path")?;
    let identity = owned_root_entry_identity(&record.fields)?;
    let scope = owned_root_platform_scope(&record.fields)?;
    let current_scope = state.filesystem().current_host_scope()?;
    if scope != current_scope {
        let mut details = std::collections::BTreeMap::new();
        details.insert(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("scope_mismatch".into()),
        );
        return Err(wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "owned runtimes root was registered for a different host scope",
            &details,
            &native_held(),
        ));
    }
    Ok(OwnedNativeRoot {
        path: std::path::PathBuf::from(path),
        identity,
    })
}
