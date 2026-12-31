//! A synced model whose label contains spaces (`gpt 6 luna` from
//! cliId `gpt-6-luna`) must be usable through the session-run pool key /
//! admission path, and pre-existing hold rows must stay readable.
#![cfg(target_os = "linux")]

use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_models::models_catalog::{DiscoveryParser, diff_catalog, parse_discovery};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};
use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};

fn open(path: &std::path::Path) -> StorageStatePorts {
    std::fs::create_dir_all(path).unwrap();
    let path = path.canonicalize().unwrap();
    std::fs::create_dir_all(path.join("locks")).unwrap();
    storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: path.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&path).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&path, vec![]).unwrap()),
    )
}

fn synced_label() -> (String, String) {
    let text = r#"{"models":[{"slug":"gpt-6-luna","display_name":"GPT-6 Luna","supported_reasoning_levels":[{"effort":"high"}]}]}"#;
    let rows = parse_discovery(DiscoveryParser::SlugJsonModels, text, "codex")
        .expect("real slug-json sync output parses");
    assert_eq!(rows.len(), 1);
    // Real sync pipeline onward: discovered rows become catalog entries
    // with cli = last plugin segment, model = label, cli_id = slug - the
    // exact shape session catalog checks consume in production.
    let diff = diff_catalog(&[], &rows);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].cli, "codex");
    assert_eq!(diff.added[0].model, "gpt 6 luna");
    assert_eq!(diff.added[0].cli_id.as_deref(), Some("gpt-6-luna"));
    (rows[0].model.clone(), rows[0].cli_id.clone())
}

#[test]
fn d29_synced_spaced_label_admits_and_holds() {
    let (label, cli_id) = synced_label();
    assert_eq!(label, "gpt 6 luna");
    assert_eq!(cli_id, "gpt-6-luna");

    let dir = tempfile::tempdir().unwrap();
    let state = open(&dir.path().join("d29"));
    let store = state.store();
    let key = HoldKey::for_model("openai.codex", Some(&label))
        .expect("spaced synced label must build a pool key (no Invalid runtime pool)");
    // Admission path used by session run: no hold -> admitted.
    wefton_sessions::runtime_pool_holds::admit(store, &key.seat_pool(), 100, &mut || Ok(()))
        .expect("admission must accept the spaced label group");

    let hold = RuntimeHold {
        key: key.clone(),
        set_at: 10,
        reason: "quota".into(),
        kind: HoldKind::Quota {
            reset_at: Some(1000),
        },
        notice_sent: false,
    };
    runtime_holds::set(store, hold, "system", &mut || Ok(())).unwrap();
    let loaded = runtime_holds::load(store, &key, 100, &mut || Ok(()))
        .unwrap()
        .expect("spaced-label hold round-trips");
    assert_eq!(loaded.quota_group(), "gpt 6 luna");
    // Admission now reports the hold (held), never Invalid runtime pool.
    let err =
        wefton_sessions::runtime_pool_holds::admit(store, &key.seat_pool(), 100, &mut || Ok(()))
            .unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("runtime_quota_held".into()))
    );
    assert_eq!(
        err.details.get("quota_group"),
        Some(&JsonValue::String("gpt 6 luna".into()))
    );
}

#[test]
fn d29_legacy_hold_rows_still_read() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(&dir.path().join("d29legacy"));
    let store = state.store();
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    let number = |n: u64| JsonValue::Number(JsonNumber::Unsigned(n));
    // Legacy pool-only row: id = hex(pool bytes), no quota_group field.
    let pool = "openai.codex";
    let legacy_id = format!("pool-{}", hex(pool.as_bytes()));
    let mut fields: std::collections::BTreeMap<String, JsonValue> = [
        ("pool", JsonValue::String(pool.into())),
        ("active", JsonValue::Bool(true)),
        ("class", JsonValue::String("quota".into())),
        ("set_at", number(10)),
        ("reason", JsonValue::String("quota".into())),
        ("attempt", number(0)),
        ("next", JsonValue::Null),
        ("retry_after", JsonValue::Null),
        ("notice_sent", JsonValue::Bool(false)),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    store
        .insert(
            "runtime-holds",
            &InsertRecord {
                id: legacy_id,
                fields: fields.clone(),
            },
        )
        .unwrap();
    let loaded = runtime_holds::load(
        store,
        &HoldKey::for_model(pool, None).unwrap(),
        100,
        &mut || Ok(()),
    )
    .unwrap()
    .expect("legacy pool-only hold stays readable");
    assert_eq!(loaded.quota_group(), "default");

    // Per-group row in the pre-D29 format: id = hex("len(pool):pool\0group").
    fields.insert("quota_group".into(), JsonValue::String("gpt-5.5".into()));
    fields.insert("next".into(), number(1000));
    let plain = format!("{}:{}\0{}", pool.len(), pool, "gpt-5.5");
    let group_id = format!("pool-{}", hex(plain.as_bytes()));
    store
        .insert(
            "runtime-holds",
            &InsertRecord {
                id: group_id,
                fields: fields.clone(),
            },
        )
        .unwrap();
    let loaded = runtime_holds::load(
        store,
        &HoldKey::for_model(pool, Some("gpt-5.5")).unwrap(),
        100,
        &mut || Ok(()),
    )
    .unwrap()
    .expect("pre-D29 per-group hold stays readable");
    assert_eq!(loaded.quota_group(), "gpt-5.5");
}
