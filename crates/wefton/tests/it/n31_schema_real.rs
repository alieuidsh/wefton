use std::collections::BTreeMap;
use std::time::Duration;
use wefton_artifacts::native_release::{
    NativeProvenance, create_staging, record_provenance, register_native_owned_root,
};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn data_dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("temporary data dir")
}

fn open_state(root: &std::path::Path) -> wefton_storage::st_store::StorageStatePorts {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let root = root.canonicalize().expect("canonical data dir");
    std::fs::create_dir_all(&root).expect("data dir exists");
    let store = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 0,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: Duration::from_secs(2),
        max_segment_bytes: 5_000_000,
    });
    let filesystem =
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).expect("adapter"));
    let credentials = Box::new(
        wefton_host_state::signin_store::host_credential_store(&root, vec![]).expect("credentials"),
    );
    storage_state_ports(store, audit, filesystem, credentials)
}

fn host_scope(root: &std::path::Path) -> PlatformScope {
    wefton_host_state::platform_scope::platform_scope(&root.canonicalize().expect("canonical"))
        .expect("host scope")
}

fn sample_provenance(scope: &PlatformScope) -> NativeProvenance {
    NativeProvenance {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-n31".into(),
        scope: scope.clone(),
        reason_code: "native".into(),
        runtime_id: "openai.codex".into(),
        install_id: "install-1".into(),
        executable_identity: "exe".into(),
        executable_digest: "digest".into(),
        asset_identities: vec!["asset-1".into()],
        source_url: "https://example.test/release".into(),
        publisher_version: "1.2.3".into(),
        acquired_at: std::time::UNIX_EPOCH + Duration::from_millis(1_700_000_000_000),
        channel: "stable".into(),
        integrity: wefton_contracts::platform_policy_records::IntegrityEvidence::NotFound,
        verification_record_ref: "ver".into(),
        capability_record_ref: "cap".into(),
    }
}

fn owned_root_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    let root = data_dir.canonicalize().expect("canonical");
    let owned = root.join("owned-native-root");
    std::fs::create_dir_all(&owned).expect("owned root dir");
    owned.canonicalize().expect("canonical owned root")
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

fn valid_identity_fields(
    state: &wefton_storage::st_store::StorageStatePorts,
    path: &std::path::Path,
) -> BTreeMap<String, JsonValue> {
    let pinned = state
        .filesystem()
        .checked_path(path, false)
        .expect("checked owned root");
    pinned.check().expect("owned root checks");
    let identity = pinned.identity().expect("live identity");
    let (secs, nanos) = match identity.birth_time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            let total = i128::try_from(duration.as_nanos()).expect("representable birth time");
            (
                total.div_euclid(1_000_000_000) as i64,
                total.rem_euclid(1_000_000_000) as u64,
            )
        }
        Err(error) => {
            let total = -i128::try_from(error.duration().as_nanos()).expect("representable span");
            (
                total.div_euclid(1_000_000_000) as i64,
                total.rem_euclid(1_000_000_000) as u64,
            )
        }
    };
    BTreeMap::from([
        (
            "device".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(identity.device)),
        ),
        (
            "inode".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(identity.inode)),
        ),
        (
            "birth_time".to_string(),
            JsonValue::Object(BTreeMap::from([
                (
                    "secs".to_string(),
                    JsonValue::Number(JsonNumber::Signed(secs)),
                ),
                (
                    "nanos".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(nanos)),
                ),
            ])),
        ),
        (
            "kind".to_string(),
            text(match identity.kind {
                wefton_state_ports::filesystem::EntryKind::File => "file",
                wefton_state_ports::filesystem::EntryKind::Directory => "directory",
            }),
        ),
    ])
}

fn valid_scope_fields(scope: &PlatformScope) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("os".to_string(), text(&scope.os)),
        ("user_identity".to_string(), text(&scope.user_identity)),
        (
            "data_dir_identity".to_string(),
            text(&scope.data_dir_identity),
        ),
        (
            "project_id".to_string(),
            match &scope.project_id {
                Some(project_id) => text(project_id),
                None => JsonValue::Null,
            },
        ),
    ])
}

fn insert_owned_root(
    state: &wefton_storage::st_store::StorageStatePorts,
    path: &std::path::Path,
    identity: JsonValue,
    scope: JsonValue,
) {
    state
        .store()
        .insert(
            "native-runtimes",
            &wefton_state_ports::store::InsertRecord {
                id: "owned_root".into(),
                fields: BTreeMap::from([
                    ("path".to_string(), text(&path.to_string_lossy())),
                    ("entry_identity".to_string(), identity),
                    ("platform_scope".to_string(), scope),
                ]),
            },
        )
        .expect("tampered owned_root inserts");
}

#[test]
fn n31_schema_provenance_round_trip_real() {
    let dir = data_dir();
    let state = open_state(dir.path());
    let scope = host_scope(dir.path());
    let provenance = sample_provenance(&scope);
    let provenance_ref = record_provenance(&state, &provenance).expect("provenance writes");
    assert!(!provenance_ref.is_empty());
    let stored = state
        .store()
        .get("native-provenance", &provenance_ref)
        .expect("provenance reads back")
        .expect("provenance record present");
    assert_eq!(stored.id, provenance_ref);
    assert_eq!(stored.version, 1);
    assert_eq!(
        stored.fields.get("install_id"),
        Some(&text("install-1")),
        "stored install_id"
    );
    assert_eq!(
        stored.fields.get("executable_identity"),
        Some(&text("exe")),
        "stored executable_identity"
    );
    assert_eq!(
        stored.fields.get("executable_digest"),
        Some(&text("digest")),
        "stored executable_digest"
    );
    assert_eq!(
        stored.fields.get("publisher_version"),
        Some(&text("1.2.3")),
        "stored publisher_version"
    );
    assert_eq!(
        stored.fields.get("acquired_at"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000))),
        "stored acquired_at millis"
    );
    match stored.fields.get("scope") {
        Some(JsonValue::Object(recorded)) => {
            assert_eq!(
                recorded.get("os"),
                Some(&text(&scope.os)),
                "stored scope os"
            );
            assert_eq!(
                recorded.get("user_identity"),
                Some(&text(&scope.user_identity)),
                "stored scope user"
            );
            assert_eq!(
                recorded.get("data_dir_identity"),
                Some(&text(&scope.data_dir_identity)),
                "stored scope data dir"
            );
        }
        _ => panic!("provenance scope reads back as an object"),
    }
}

#[test]
fn n31_schema_staging_reaches_registered_root_real() {
    let dir = data_dir();
    let state = open_state(dir.path());
    let scope = host_scope(dir.path());
    let owned = owned_root_dir(dir.path());

    insert_owned_root(
        &state,
        &owned,
        JsonValue::Object(valid_identity_fields(&state, &owned)),
        JsonValue::Object(valid_scope_fields(&scope)),
    );
    let recorded = state
        .store()
        .get("native-runtimes", "owned_root")
        .expect("registration reads back")
        .expect("owned_root record present");
    assert_eq!(
        recorded.fields.get("path"),
        Some(&text(&owned.to_string_lossy())),
        "stored path"
    );
    let identity = recorded
        .fields
        .get("entry_identity")
        .expect("stored EntryIdentity");
    assert!(
        matches!(identity, JsonValue::Object(_)),
        "stored identity is complete"
    );
    let recorded_scope = recorded
        .fields
        .get("platform_scope")
        .expect("stored host scope");
    assert!(
        matches!(recorded_scope, JsonValue::Object(_)),
        "stored scope is complete"
    );
    create_staging(&state, "openai.codex", "op-1").expect("staging reaches the root");
    assert!(
        owned.join("runtimes/openai.codex/staging/op-1").is_dir(),
        "production path creates the staging dir under the recorded path"
    );
}

#[test]
fn n31_schema_root_rejects_missing_fields_real() {
    for missing in ["entry_identity", "platform_scope"] {
        let dir = data_dir();
        let state = open_state(dir.path());
        let scope = host_scope(dir.path());
        let owned = owned_root_dir(dir.path());
        let mut fields = BTreeMap::from([("path".to_string(), text(&owned.to_string_lossy()))]);
        if missing != "entry_identity" {
            fields.insert(
                "entry_identity".to_string(),
                JsonValue::Object(valid_identity_fields(&state, &owned)),
            );
        }
        if missing != "platform_scope" {
            fields.insert(
                "platform_scope".to_string(),
                JsonValue::Object(valid_scope_fields(&scope)),
            );
        }
        state
            .store()
            .insert(
                "native-runtimes",
                &wefton_state_ports::store::InsertRecord {
                    id: "owned_root".into(),
                    fields,
                },
            )
            .expect("incomplete owned_root inserts");
        let error = create_staging(&state, "openai.codex", "op-1")
            .expect_err("record missing a field must refuse");
        assert_eq!(error.code, ErrorCode::InvalidInput, "missing {missing}");
        assert_eq!(
            error.message,
            format!("owned runtimes root record is missing field \"{missing}\""),
            "missing {missing}"
        );
        assert_eq!(reason(&error), Some("native_root_record_invalid"));
    }
}

#[test]
fn n31_schema_root_rejects_wrong_types_real() {
    {
        let dir = data_dir();
        let state = open_state(dir.path());
        let scope = host_scope(dir.path());
        let owned = owned_root_dir(dir.path());
        insert_owned_root(
            &state,
            &owned,
            text("not-an-identity"),
            JsonValue::Object(valid_scope_fields(&scope)),
        );
        let error = create_staging(&state, "openai.codex", "op-1")
            .expect_err("record with a wrong-typed field must refuse");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.message,
            "owned runtimes root record field \"entry_identity\" has an invalid value"
        );
        assert_eq!(reason(&error), Some("native_root_record_invalid"));
    }
    {
        let dir = data_dir();
        let state = open_state(dir.path());
        let scope = host_scope(dir.path());
        let owned = owned_root_dir(dir.path());
        let mut scope_fields = valid_scope_fields(&scope);
        scope_fields.insert("os".to_string(), JsonValue::Number(JsonNumber::Unsigned(7)));
        insert_owned_root(
            &state,
            &owned,
            JsonValue::Object(valid_identity_fields(&state, &owned)),
            JsonValue::Object(scope_fields),
        );
        let error = create_staging(&state, "openai.codex", "op-1")
            .expect_err("record with a wrong-typed field must refuse");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.message,
            "owned runtimes root record field \"platform_scope.os\" has an invalid value"
        );
        assert_eq!(reason(&error), Some("native_root_record_invalid"));
    }
}

#[test]
fn n31_schema_root_rejects_scope_mismatch_real() {
    let dir = data_dir();
    let state = open_state(dir.path());
    let scope = host_scope(dir.path());
    let owned = owned_root_dir(dir.path());
    register_native_owned_root(&state, &owned).expect("owner registration writes");

    let mut altered = valid_scope_fields(&scope);
    altered.insert(
        "user_identity".to_string(),
        text(&format!("{}-elsewhere", scope.user_identity)),
    );
    state
        .store()
        .update(
            "native-runtimes",
            "owned_root",
            Some(1),
            &mut |record: &mut wefton_state_ports::store::StoredRecord| {
                record.fields.insert(
                    "platform_scope".to_string(),
                    JsonValue::Object(altered.clone()),
                );
                Ok(None)
            },
        )
        .expect("stored scope rewritten");
    let error = create_staging(&state, "openai.codex", "op-1")
        .expect_err("a different host scope must refuse");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.message,
        "owned runtimes root was registered for a different host scope"
    );
    assert_eq!(reason(&error), Some("scope_mismatch"));
}

#[test]
fn n31_schema_staging_refuses_swapped_identity_real() {
    let dir = data_dir();
    let state = open_state(dir.path());
    let scope = host_scope(dir.path());
    let owned = owned_root_dir(dir.path());
    let mut identity = valid_identity_fields(&state, &owned);
    let device = match identity.get("device") {
        Some(JsonValue::Number(JsonNumber::Unsigned(device))) => device + 1,
        _ => panic!("live identity carries a device number"),
    };
    identity.insert(
        "device".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(device)),
    );
    insert_owned_root(
        &state,
        &owned,
        JsonValue::Object(identity),
        JsonValue::Object(valid_scope_fields(&scope)),
    );
    let error =
        create_staging(&state, "openai.codex", "op-1").expect_err("a swapped identity must refuse");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "owned runtimes root identity does not match its registration record"
    );
    assert_eq!(reason(&error), Some("native_root_identity_mismatch"));
}

fn owned_root_error_with_identity(
    mutate: impl FnOnce(&mut BTreeMap<String, JsonValue>),
) -> WeftonError {
    let dir = data_dir();
    let state = open_state(dir.path());
    let scope = host_scope(dir.path());
    let owned = owned_root_dir(dir.path());
    let mut identity = valid_identity_fields(&state, &owned);
    mutate(&mut identity);
    insert_owned_root(
        &state,
        &owned,
        JsonValue::Object(identity),
        JsonValue::Object(valid_scope_fields(&scope)),
    );
    create_staging(&state, "openai.codex", "op-1").expect_err("tampered identity must refuse")
}

#[test]
fn n31_schema_root_reads_unsigned_full_range_real() {
    for (device, inode) in [
        (u64::MAX, u64::MAX),
        (i64::MAX as u64 + 1, i64::MAX as u64 + 1),
        (u64::MAX, i64::MAX as u64 + 1),
    ] {
        let dir = data_dir();
        let state = open_state(dir.path());
        let scope = host_scope(dir.path());
        let owned = owned_root_dir(dir.path());
        let mut identity = valid_identity_fields(&state, &owned);
        identity.insert(
            "device".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(device)),
        );
        identity.insert(
            "inode".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(inode)),
        );
        insert_owned_root(
            &state,
            &owned,
            JsonValue::Object(identity),
            JsonValue::Object(valid_scope_fields(&scope)),
        );
        let stored = state
            .store()
            .get("native-runtimes", "owned_root")
            .expect("registration reads back")
            .expect("owned_root record present");
        match stored.fields.get("entry_identity") {
            Some(JsonValue::Object(recorded)) => {
                assert_eq!(
                    recorded.get("device"),
                    Some(&JsonValue::Number(JsonNumber::Unsigned(device))),
                    "stored device {device}"
                );
                assert_eq!(
                    recorded.get("inode"),
                    Some(&JsonValue::Number(JsonNumber::Unsigned(inode))),
                    "stored inode {inode}"
                );
            }
            _ => panic!("stored identity reads back as an object"),
        }

        let error = create_staging(&state, "openai.codex", "op-1")
            .expect_err("a foreign identity must refuse at identity comparison");
        assert_eq!(error.code, ErrorCode::InvalidInput, "device {device}");
        assert_eq!(
            error.message, "owned runtimes root identity does not match its registration record",
            "device {device} inode {inode}"
        );
        assert_eq!(reason(&error), Some("native_root_identity_mismatch"));
    }
}

#[test]
fn n31_schema_root_rejects_out_of_range_numeric_real() {
    for (field, expected) in [
        ("device", "entry_identity.device"),
        ("inode", "entry_identity.inode"),
    ] {
        let error = owned_root_error_with_identity(|identity| {
            identity.insert(field.to_string(), JsonValue::Number(JsonNumber::Signed(-1)));
        });
        assert_eq!(error.code, ErrorCode::InvalidInput, "{field}");
        assert_eq!(
            error.message,
            format!("owned runtimes root record field \"{expected}\" has an invalid value"),
            "{field}"
        );
        assert_eq!(reason(&error), Some("native_root_record_invalid"));
    }
    let error = owned_root_error_with_identity(|identity| {
        if let Some(JsonValue::Object(birth_time)) = identity.get_mut("birth_time") {
            birth_time.insert(
                "nanos".to_string(),
                JsonValue::Number(JsonNumber::Signed(-1)),
            );
        }
    });
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "owned runtimes root record field \"entry_identity.birth_time.nanos\" has an invalid value"
    );
    assert_eq!(reason(&error), Some("native_root_record_invalid"));
    let error = owned_root_error_with_identity(|identity| {
        if let Some(JsonValue::Object(birth_time)) = identity.get_mut("birth_time") {
            birth_time.insert(
                "secs".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            );
        }
    });
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "owned runtimes root record field \"entry_identity.birth_time.secs\" has an invalid value"
    );
    assert_eq!(reason(&error), Some("native_root_record_invalid"));
    let error = owned_root_error_with_identity(|identity| {
        if let Some(JsonValue::Object(birth_time)) = identity.get_mut("birth_time") {
            birth_time.insert(
                "nanos".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1_000_000_000)),
            );
        }
    });
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "owned runtimes root record field \"entry_identity.birth_time\" has an invalid value"
    );
    assert_eq!(reason(&error), Some("native_root_record_invalid"));
}

#[test]
fn n31_schema_canonical_refuses_underscore_real() {
    let dir = data_dir();
    let state = open_state(dir.path());
    let error = state
        .store()
        .get("foo_bar", "x")
        .expect_err("an arbitrary underscore name still refuses");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid collection name: foo_bar");
}
