//! First-use setup attempts: what setup tried per runtime, in order.
//!
//! Record transfers of selected vendor programs for doctor. A lost or
//! damaged file only clears the display. Admission uses the registry.

use std::collections::BTreeMap;
use std::path::Path;

const ATTEMPTS_FILE: &str = "setup-attempts.json";
const READ_LIMIT: u64 = 65536;
const MAX_ENTRIES: usize = 32;

/// One setup attempt: a source tried for a runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SetupAttempt {
    /// Unix seconds when the attempt ran.
    pub at: u64,
    /// `fetch` for a vendor download.
    pub kind: String,
    /// The version tried, or empty when unknown.
    pub version: String,
    /// The download URL.
    pub address: String,
    /// `ok` or `unreachable`.
    pub outcome: String,
}

pub(crate) fn with_path_hint(data: &Path, id: &str, en: &str, zh: &str) -> (String, String) {
    if super::paid_models::untypeable(data) {
        return (
            format!("{en} {}", super::paid_models::RENAME_DATA_DIR),
            format!("{zh}{}", super::paid_models::RENAME_DATA_DIR_ZH),
        );
    }
    let command = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
        .flag("runtime", id)
        .raw("--runtime-binary");
    (
        format!("{en} To use a local program, enter `{command}` followed by its path."),
        format!("{zh}若要使用本機程式，請在 `{command}` 後面加上程式路徑。"),
    )
}

/// The (c) sentence: a runtime that is neither reachable nor packed. One
/// sentence in both languages, saying exactly what the user can do: the
/// command, the address the fetch tried, and the proxy.
pub(crate) fn setup_failure_sentence(
    data: &Path,
    id: &str,
    version: &str,
    url: &str,
    fetch: &str,
) -> (String, String) {
    if super::paid_models::untypeable(data) {
        return with_path_hint(
            data,
            id,
            &format!("Cannot set up {id} {version}. {url} is unreachable. Check the proxy."),
            &format!("無法設定 {id} {version}。{url} 無法連線，請檢查代理設定。"),
        );
    }
    with_path_hint(
        data,
        id,
        &format!(
            "cannot set up {id} {version}: {url} is unreachable and no usable copy is on disk, \
             check the proxy and run `{fetch}` again."
        ),
        &format!(
            "無法設定 {id} {version}：{url} 無法連線且磁碟上沒有可用的副本，\
             請檢查代理設定再執行 `{fetch}`。"
        ),
    )
}

fn attempts_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("runtimes").join(ATTEMPTS_FILE)
}

fn text(entry: &serde_json::Value, key: &str) -> String {
    entry
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn number(entry: &serde_json::Value, key: &str) -> u64 {
    entry
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

/// Parse the attempts file. Anything malformed reads as empty.
pub(crate) fn parse_attempts(bytes: &[u8]) -> BTreeMap<String, Vec<SetupAttempt>> {
    let mut out: BTreeMap<String, Vec<SetupAttempt>> = BTreeMap::new();
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return out;
    };
    let Some(map) = document.as_object() else {
        return out;
    };
    for (runtime, entries) in map {
        if runtime.is_empty() || runtime.len() > 128 {
            continue;
        }
        let Some(list) = entries.as_array() else {
            continue;
        };
        let mut attempts = Vec::new();
        for entry in list.iter().take(MAX_ENTRIES) {
            let kind = text(entry, "kind");
            if kind != "fetch" {
                continue;
            }
            let outcome = text(entry, "outcome");
            if outcome != "ok" && outcome != "unreachable" {
                continue;
            }
            attempts.push(SetupAttempt {
                at: number(entry, "at"),
                kind,
                version: text(entry, "version"),
                address: text(entry, "address"),
                outcome,
            });
        }
        if !attempts.is_empty() {
            out.insert(runtime.clone(), attempts);
        }
    }
    out
}

fn render_attempts(map: &BTreeMap<String, Vec<SetupAttempt>>) -> String {
    let mut document = serde_json::Map::new();
    for (runtime, attempts) in map {
        let entries: Vec<serde_json::Value> = attempts
            .iter()
            .take(MAX_ENTRIES)
            .map(|attempt| {
                serde_json::json!({
                    "at": attempt.at,
                    "kind": attempt.kind,
                    "version": attempt.version,
                    "address": attempt.address,
                    "outcome": attempt.outcome,
                })
            })
            .collect();
        document.insert(runtime.clone(), serde_json::Value::Array(entries));
    }
    serde_json::Value::Object(document).to_string()
}

/// Replace one runtime's attempts. Best-effort: recording must never fail
/// the setup it observes.
pub(crate) fn record_attempts(data_dir: &Path, runtime: &str, attempts: &[SetupAttempt]) {
    if runtime.is_empty() || runtime.len() > 128 {
        return;
    }
    let path = attempts_path(data_dir);
    let mut map = read_attempts(data_dir);
    if attempts.is_empty() {
        map.remove(runtime);
    } else {
        map.insert(runtime.to_owned(), attempts.to_vec());
    }
    let rendered = render_attempts(&map);
    if rendered.len() as u64 > READ_LIMIT {
        return;
    }
    let Some(parent) = path.parent() else { return };
    let Ok(pin) = wefton_storage::st_must_exist::pin_data_dir(data_dir) else {
        return;
    };
    if pin.create_below(parent).is_err() {
        return;
    }
    // Publish only a complete, private file, even under umask zero.
    use std::io::Write as _;
    let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    let bytes = wefton_foundation::redact::scrub_bytes(rendered.as_bytes());
    if file.write_all(&bytes).is_ok() {
        let _ = file.persist(path);
    }
}

/// Read all recorded attempts. Anything unreadable reads as empty.
pub(crate) fn read_attempts(data_dir: &Path) -> BTreeMap<String, Vec<SetupAttempt>> {
    wefton_foundation::fs_probe::read_regular_file_bounded(&attempts_path(data_dir), READ_LIMIT)
        .map(|bytes| parse_attempts(&bytes))
        .unwrap_or_default()
}

#[cfg(test)]
mod setup_attempts_tests {
    use super::*;

    fn attempt(kind: &str, outcome: &str) -> SetupAttempt {
        SetupAttempt {
            at: 1_700_000_000,
            kind: kind.into(),
            version: "1.4.14-R7309.1".into(),
            address: "https://example.invalid/muse".into(),
            outcome: outcome.into(),
        }
    }

    #[test]
    fn failure_sentence_is_one_sentence_with_command_address_and_proxy() {
        let (en, zh) = setup_failure_sentence(
            Path::new("folder\n"),
            "meta.muse",
            "1.0",
            "https://example.invalid/muse",
            crate::app_entry::paid_models::RENAME_DATA_DIR,
        );
        assert!(en.contains("Rename the data folder") && zh.contains("請重新命名"));
        assert!(!en.contains('`') && !zh.contains('`'));
        let (en, zh) = setup_failure_sentence(
            Path::new("data"),
            "meta.muse",
            "1.4.14-R7309.1",
            "https://example.invalid/muse",
            "wefton setup fetch --runtime meta.muse",
        );
        assert_eq!(
            en,
            "cannot set up meta.muse 1.4.14-R7309.1: https://example.invalid/muse is unreachable \
             and no usable copy is on disk, check the proxy and run \
             `wefton setup fetch --runtime meta.muse` again. To use a local program, enter `wefton setup --runtime meta.muse --runtime-binary` followed by its path."
        );
        assert_eq!(
            zh,
            "無法設定 meta.muse 1.4.14-R7309.1：https://example.invalid/muse 無法連線且磁碟上沒有可用的副本，請檢查代理設定再執行 \
             `wefton setup fetch --runtime meta.muse`。若要使用本機程式，請在 `wefton setup --runtime meta.muse --runtime-binary` 後面加上程式路徑。"
        );
    }

    #[test]
    fn attempts_round_trip_and_reject_unknown_kinds() {
        let mut map = BTreeMap::new();
        map.insert(
            "meta.muse".to_owned(),
            vec![attempt("fetch", "unreachable"), attempt("fetch", "ok")],
        );
        let rendered = render_attempts(&map);
        assert_eq!(parse_attempts(rendered.as_bytes()), map);
        let bad = serde_json::json!({
            "meta.muse": [
                {"at": 1, "kind": "sidechannel", "version": "", "address": "", "outcome": "ok"},
                {"at": 1, "kind": "fetch", "version": "", "address": "", "outcome": "maybe"},
            ],
            "": [{"at": 1, "kind": "fetch", "version": "", "address": "", "outcome": "ok"}],
        });
        assert!(parse_attempts(bad.to_string().as_bytes()).is_empty());
        assert!(parse_attempts(b"not json").is_empty());
        assert!(parse_attempts(b"[]").is_empty());
    }

    #[test]
    fn record_replaces_one_runtime_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        record_attempts(dir.path(), "meta.muse", &[attempt("fetch", "ok")]);
        record_attempts(dir.path(), "pi.pi", &[attempt("fetch", "unreachable")]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(attempts_path(dir.path()))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let map = read_attempts(dir.path());
        assert_eq!(map.len(), 2);
        assert_eq!(map["meta.muse"][0].outcome, "ok");
        record_attempts(dir.path(), "meta.muse", &[attempt("fetch", "unreachable")]);
        let map = read_attempts(dir.path());
        assert_eq!(map.len(), 2);
        assert_eq!(map["meta.muse"][0].outcome, "unreachable");
        record_attempts(dir.path(), "meta.muse", &[]);
        assert_eq!(read_attempts(dir.path()).len(), 1);
    }
}
