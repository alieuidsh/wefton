use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, OwnedEntry, RenameDestination,
};

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

pub fn open_data_registry(
    fs: &dyn FilesystemPort,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let dir = fs.bound_data_root()?.join("runtimes");
    let pin = fs.checked_path(&dir, false)?;
    let identity = pin
        .identity()
        .ok_or_else(|| error(ErrorCode::NotFound, "runtime directory not found"))?;
    pin.check()?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: dir,
        authorized_identity: identity,
    })?;
    pin.close()?;
    Ok(boundary)
}

pub fn save(
    boundary: &dyn FilesystemBoundary,
    destination: &mut dyn RenameDestination,
    stage: &Path,
    runtimes: &[JsonValue],
) -> Result<(), WeftonError> {
    let document = JsonValue::Object(BTreeMap::from([
        ("version".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
        ("runtimes".into(), JsonValue::Array(runtimes.to_vec())),
    ]));
    let (bytes, _) = wefton_foundation::core_error::canonical_body_digest(&document)?;
    if bytes.len() > 262_144 {
        return Err(error(
            ErrorCode::LimitExceeded,
            "runtime registry exceeds size limit",
        ));
    }
    let staged = boundary.create_file(stage, &bytes, 0o600)?;
    publish(staged, destination)
}

fn publish(
    mut staged: Box<dyn OwnedEntry>,
    destination: &mut dyn RenameDestination,
) -> Result<(), WeftonError> {
    if let Err(err) = staged.rename(destination) {
        let _ = staged.remove();
        return Err(err);
    }
    Ok(())
}

pub fn load(boundary: &dyn FilesystemBoundary) -> Result<Vec<JsonValue>, WeftonError> {
    let bytes = boundary.read_bounded(Path::new("registry.json"), 262_144)?;
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Vec<JsonValue>, WeftonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        error(
            ErrorCode::IntegrityFailure,
            "invalid runtime registry encoding",
        )
    })?;
    let parsed = wefton_plugin_rules::manifest::parse_manifest_text(
        text,
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .map_err(|_| error(ErrorCode::IntegrityFailure, "invalid runtime registry JSON"))?;
    let JsonValue::Object(mut object) = parsed else {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "invalid runtime registry document",
        ));
    };
    match object.remove("version") {
        Some(JsonValue::Number(JsonNumber::Unsigned(1) | JsonNumber::Signed(1))) => (),
        _ => {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "unknown runtime registry version",
            ));
        }
    }
    match (object.remove("runtimes"), object.is_empty()) {
        (Some(JsonValue::Array(runtimes)), true) => Ok(runtimes),
        _ => Err(error(
            ErrorCode::IntegrityFailure,
            "invalid runtime registry contents",
        )),
    }
}

pub fn snapshot_entries(fs: &dyn FilesystemPort) -> Result<Vec<JsonValue>, WeftonError> {
    match open_data_registry(fs).and_then(|boundary| load(boundary.as_ref())) {
        Ok(entries) => Ok(entries),
        Err(err) if err.code == ErrorCode::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

pub fn replace_registry(fs: &dyn FilesystemPort, entries: &[JsonValue]) -> Result<(), WeftonError> {
    super::n01_runtime_ready::ensure_runtimes_dir(fs)?;
    let boundary = open_data_registry(fs)?;
    let registry = Path::new("registry.json");
    let mut destination = match boundary.stat(registry)? {
        Some(identity) => boundary.acquire_owned(registry, &identity, "n01-runtime-ready")?,
        None => boundary.new_child_destination(registry)?,
    };
    save(
        boundary.as_ref(),
        &mut *destination,
        Path::new("ready.tmp"),
        entries,
    )
}

/// Takes back one runtime's row: it becomes what `snapshot` held, or goes when
/// the snapshot had none. Every other row stays as it is now.
pub fn restore_entry(
    fs: &dyn FilesystemPort,
    snapshot: &[JsonValue],
    id: &str,
) -> Result<(), WeftonError> {
    let is_id = |entry: &&JsonValue| {
        matches!(entry, JsonValue::Object(fields)
            if matches!(fields.get("id"), Some(JsonValue::String(found)) if found == id))
    };
    let mut entries = snapshot_entries(fs)?;
    entries.retain(|entry| !is_id(&entry));
    entries.extend(snapshot.iter().filter(is_id).cloned());
    replace_registry(fs, &entries)
}

pub fn inventory(
    fs: &dyn FilesystemPort,
) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
    let loaded = open_data_registry(fs).and_then(|boundary| load(boundary.as_ref()));
    match loaded {
        Ok(entries) => entries.iter().map(entry_from_json).collect(),
        Err(err) if err.code == ErrorCode::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

fn entry_from_json(
    value: &JsonValue,
) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
    let bad = || {
        error(
            ErrorCode::IntegrityFailure,
            "invalid runtime registry entry",
        )
    };
    let JsonValue::Object(fields) = value else {
        return Err(bad());
    };
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    };
    let flag = |key: &str| matches!(fields.get(key), Some(JsonValue::Bool(true)));
    let id = text("id").filter(|id| !id.is_empty()).ok_or_else(bad)?;
    let state = text("state")
        .and_then(|state| plugin_state(&state))
        .ok_or_else(bad)?;
    Ok(wefton_feature_ports::plugins::ManifestEntry {
        id,
        state,
        path: text("path"),
        plugin_version: text("plugin_version").unwrap_or_default(),
        digest: text("digest").unwrap_or_default(),
        command: match fields.get("version_argv") {
            Some(JsonValue::Array(args)) => match args.first() {
                Some(JsonValue::String(first)) => Some(first.clone()),
                _ => None,
            },
            _ => None,
        },
        serve: flag("serve"),
        report_tested_at: text("report_tested_at"),
        report_status: text("report_status"),
        fixture: flag("fixture"),
        manifest: value.clone(),
    })
}

fn plugin_state(text: &str) -> Option<wefton_contracts::proto_vocab::PluginState> {
    use wefton_contracts::proto_vocab::PluginState as S;
    Some(match text {
        "DISCOVERED" => S::Discovered,
        "TRUST_REVIEW" => S::TrustReview,
        "INSTALLED" => S::Installed,
        "UNCONFIGURED" => S::Unconfigured,
        "AUTH_REQUIRED" => S::AuthRequired,
        "PROBED" => S::Probed,
        "READY" => S::Ready,
        "DRAINING" => S::Draining,
        "DISABLED" => S::Disabled,
        "REMOVED" => S::Removed,
        "INCOMPATIBLE" => S::Incompatible,
        "QUARANTINED" => S::Quarantined,
        "UPDATING" => S::Updating,
        "FAILED" => S::Failed,
        "UNSUPPORTED_OS" => S::UnsupportedOs,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailedStage;
    impl RenameDestination for FailedStage {}
    impl OwnedEntry for FailedStage {
        fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
            wefton_state_ports::filesystem::EntryIdentity {
                device: 0,
                inode: 0,
                birth_time: std::time::UNIX_EPOCH,
                kind: wefton_state_ports::filesystem::EntryKind::File,
            }
        }
        fn write(&mut self, _: &[u8], _: u32) -> Result<(), WeftonError> {
            Ok(())
        }
        fn rename(&mut self, _: &mut dyn RenameDestination) -> Result<(), WeftonError> {
            Err(error(ErrorCode::Conflict, "original rename error"))
        }
        fn remove(self: Box<Self>) -> Result<(), WeftonError> {
            Err(error(ErrorCode::IoError, "cleanup error"))
        }
    }
    #[test]
    fn rename_error_survives_cleanup_failure() {
        let err = publish(Box::new(FailedStage), &mut FailedStage).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(err.message, "original rename error");
    }

    #[test]
    fn rejects_corrupt_and_unknown_version() {
        assert!(decode(b"{").is_err());
        assert!(decode(br#"{"version":2,"runtimes":[]}"#).is_err());
        assert_eq!(decode(br#"{"version":1,"runtimes":[]}"#).unwrap(), vec![]);
    }

    #[test]
    fn entries_map_to_inventory_rows() {
        let value = wefton_plugin_rules::manifest::parse_manifest_text(
            r#"{"id":"openai.codex","state":"INSTALLED","plugin_version":"1","digest":"d","serve":false,"fixture":true,"version_argv":["codex","--version"]}"#,
            wefton_plugin_rules::manifest::ManifestFormat::Json,
        )
        .unwrap();
        let row = entry_from_json(&value).unwrap();
        assert_eq!(row.id, "openai.codex");
        assert_eq!(
            row.state,
            wefton_contracts::proto_vocab::PluginState::Installed
        );
        assert_eq!(row.command.as_deref(), Some("codex"));
        assert!(row.fixture && !row.serve);
        assert!(entry_from_json(&JsonValue::Null).is_err());
        assert!(plugin_state("NOT_A_STATE").is_none());
    }
}
