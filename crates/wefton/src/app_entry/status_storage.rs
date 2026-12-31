use std::path::Path;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_host_state::storage_report::{WalkBudget, storage_report};

fn number(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}
fn object(items: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(items.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

pub(crate) fn reply_retention(path: &Path) -> Option<JsonValue> {
    use std::time::Duration;
    use wefton_feature_ports::messages::reply_evidence;
    use wefton_storage::st_must_exist::pin_data_dir;
    use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store};
    let pin = pin_data_dir(path).ok()?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: path.into(),
            lock_timeout: Duration::from_millis(50),
            max_cache_bytes: 0,
        },
    );
    let mut projects =
        wefton_maintenance::ops_retention_data::reply_retention_protected_projects(&store).ok()?;
    let evidence = path.join(reply_evidence::DIRECTORY);
    projects.retain(|project| {
        std::fs::symlink_metadata(evidence.join(project).join(reply_evidence::REPLIES))
            .is_ok_and(|metadata| metadata.is_dir())
    });
    (!projects.is_empty()).then(|| object(vec![
        ("projects", JsonValue::Array(projects.into_iter().map(JsonValue::String).collect())),
        ("message", JsonValue::String("Saved replies exceed the storage limit because the remaining replies are protected.".into())),
        ("message_zh_tw", JsonValue::String("已儲存的回覆超出容量上限，因為剩餘的回覆仍受保護。".into())),
    ]))
}

pub(super) fn storage(path: &Path) -> JsonValue {
    let report = storage_report(path, WalkBudget::default());
    let stores = report
        .stores
        .into_iter()
        .map(|s| {
            object(vec![
                ("name", JsonValue::String(s.name.into())),
                ("path", JsonValue::String(s.rel_path)),
                ("bytes", number(s.bytes)),
                ("entries", number(s.entries)),
                ("partial", JsonValue::Bool(s.partial)),
            ])
        })
        .collect();
    let volume = report.volume.map_or(JsonValue::Null, |v| {
        object(vec![
            ("totalBytes", number(v.total_bytes)),
            ("freeBytes", number(v.free_bytes)),
            (
                "freePercent",
                JsonValue::Number(JsonNumber::Float(if v.total_bytes == 0 {
                    0.0
                } else {
                    v.free_bytes as f64 * 100.0 / v.total_bytes as f64
                })),
            ),
        ])
    });
    let mut fields = vec![
        ("stores", JsonValue::Array(stores)),
        ("otherBytes", number(report.other_bytes)),
        ("totalBytes", number(report.total_bytes)),
        ("partial", JsonValue::Bool(report.partial)),
        ("volume", volume),
    ];
    if let Some(reply_retention) = reply_retention(path) {
        fields.push(("replyRetention", reply_retention));
    }
    object(fields)
}
