//! Compare admitted runtime versions against the reviewed release table
//! for the host platform without network access or disk writes.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use wefton_contracts::runtime_list::resolve::{compare_for, parse_version};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_foundation::redact::{held_value_registry, scrub_secrets};

use super::fetch::valid_runtime_id;
use super::table::parse_reviewed_versions;

pub const STATUS_CURRENT: &str = "current";
pub const STATUS_UPDATE_AVAILABLE: &str = "update_available";
pub const STATUS_NEWER_THAN_TABLE: &str = "newer_than_table";
pub const STATUS_UNKNOWN: &str = "unknown";

pub const REASON_ADMITTED_VERSION_MISSING: &str = "admitted_version_missing";
pub const REASON_ADMITTED_VERSION_UNPARSEABLE: &str = "admitted_version_unparseable";
pub const REASON_REVIEWED_VERSION_UNPARSEABLE: &str = "reviewed_version_unparseable";
pub const REASON_NOT_IN_TABLE: &str = "fetch_not_in_table";
pub const REASON_RUNTIME_NOT_ADMITTED: &str = "runtime_not_admitted";
pub const REASON_RUNTIME_ID_INVALID: &str = "runtime_id_invalid";
pub const REASON_ADMITTED_VERSION_UNSAFE: &str = "admitted_version_unsafe";
pub const REASON_REVIEWED_VERSION_UNSAFE: &str = "reviewed_version_unsafe";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    Current,
    UpdateAvailable { admitted: String, reviewed: String },
    NewerThanTable,
    Unknown { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeUpdateCheck {
    pub runtime_id: String,
    pub status: UpdateStatus,
    pub admitted: Option<String>,
    pub reviewed: Option<String>,
    pub command: Option<String>,
    pub reason: Option<String>,
    pub message: String,
    pub message_zh_tw: String,
}

impl RuntimeUpdateCheck {
    pub fn status_str(&self) -> &'static str {
        match &self.status {
            UpdateStatus::Current => STATUS_CURRENT,
            UpdateStatus::UpdateAvailable { .. } => STATUS_UPDATE_AVAILABLE,
            UpdateStatus::NewerThanTable => STATUS_NEWER_THAN_TABLE,
            UpdateStatus::Unknown { .. } => STATUS_UNKNOWN,
        }
    }

    pub fn to_json_value(&self) -> JsonValue {
        let mut map = BTreeMap::from([
            (
                "runtime_id".into(),
                JsonValue::String(self.runtime_id.clone()),
            ),
            ("status".into(), JsonValue::String(self.status_str().into())),
            ("message".into(), JsonValue::String(self.message.clone())),
            (
                "message_zh_tw".into(),
                JsonValue::String(self.message_zh_tw.clone()),
            ),
        ]);
        if let Some(admitted) = &self.admitted {
            map.insert("admitted".into(), JsonValue::String(admitted.clone()));
        }
        if let Some(reviewed) = &self.reviewed {
            map.insert("reviewed".into(), JsonValue::String(reviewed.clone()));
        }
        if let Some(command) = &self.command {
            map.insert("command".into(), JsonValue::String(command.clone()));
        }
        if let Some(reason) = &self.reason {
            map.insert("reason".into(), JsonValue::String(reason.clone()));
        }
        JsonValue::Object(map)
    }
}

/// Whether `text` may be echoed into check output: the credential scrubber
/// must leave it unchanged, so credential-shaped ids and version labels from
/// the registry, the table or a `--runtime` filter never reach rows, messages
/// or generated commands.
fn is_safe_to_echo(text: &str) -> bool {
    scrub_secrets(text, &held_value_registry()) == text
}

fn safe_version_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if !is_safe_to_echo(trimmed) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn unknown_row(
    runtime_id: String,
    admitted: Option<String>,
    reviewed: Option<String>,
    reason: &str,
    message: String,
    message_zh_tw: String,
) -> RuntimeUpdateCheck {
    RuntimeUpdateCheck {
        runtime_id,
        status: UpdateStatus::Unknown {
            reason: reason.to_owned(),
        },
        admitted,
        reviewed,
        command: None,
        reason: Some(reason.to_owned()),
        message,
        message_zh_tw,
    }
}

/// Build an `unknown` row when a requested runtime id is not admitted.
pub fn not_admitted_row(runtime_id: &str) -> RuntimeUpdateCheck {
    // A credential-shaped filter id passes the charset rule, so it is
    // scrub-checked too: unsafe ids are never echoed, in `runtime_id` or in
    // either message.
    if !valid_runtime_id(runtime_id) || !is_safe_to_echo(runtime_id) {
        return unknown_row(
            "invalid".to_owned(),
            None,
            None,
            REASON_RUNTIME_ID_INVALID,
            "runtime id is invalid".to_owned(),
            "執行環境編號無效".to_owned(),
        );
    }
    unknown_row(
        runtime_id.to_owned(),
        None,
        None,
        REASON_RUNTIME_NOT_ADMITTED,
        format!("{runtime_id} is not admitted"),
        format!("{runtime_id} 尚未核准"),
    )
}

pub fn compare_against_reviewed(
    runtime_id: &str,
    admitted_raw: &str,
    reviewed_raw: Option<&str>,
    os: &str,
    arch: &str,
) -> RuntimeUpdateCheck {
    if !valid_runtime_id(runtime_id) || !is_safe_to_echo(runtime_id) {
        return unknown_row(
            "invalid".to_owned(),
            None,
            None,
            REASON_RUNTIME_ID_INVALID,
            "runtime id is invalid".to_owned(),
            "執行環境編號無效".to_owned(),
        );
    }
    let admitted_label = safe_version_label(admitted_raw);
    let Some(reviewed_raw) = reviewed_raw else {
        return unknown_row(
            runtime_id.to_owned(),
            admitted_label,
            None,
            REASON_NOT_IN_TABLE,
            format!("{runtime_id} has no reviewed release for {os}/{arch}"),
            format!("{runtime_id} 在 {os}/{arch} 沒有已審核的發行版本"),
        );
    };
    let reviewed_label = safe_version_label(reviewed_raw);
    if admitted_raw.trim().is_empty() {
        return unknown_row(
            runtime_id.to_owned(),
            None,
            reviewed_label,
            REASON_ADMITTED_VERSION_MISSING,
            format!("{runtime_id} admitted version is missing"),
            format!("{runtime_id} 缺少已核准版本"),
        );
    }
    let Ok(_admitted_ver) = parse_version(admitted_raw) else {
        return unknown_row(
            runtime_id.to_owned(),
            admitted_label,
            reviewed_label,
            REASON_ADMITTED_VERSION_UNPARSEABLE,
            format!("{runtime_id} admitted version cannot be parsed as semver"),
            format!("{runtime_id} 的已核准版本無法解析為語意化版本"),
        );
    };
    let Ok(_reviewed_ver) = parse_version(reviewed_raw) else {
        return unknown_row(
            runtime_id.to_owned(),
            admitted_label,
            reviewed_label,
            REASON_REVIEWED_VERSION_UNPARSEABLE,
            format!("{runtime_id} reviewed version cannot be parsed as semver"),
            format!("{runtime_id} 的已審核版本無法解析為語意化版本"),
        );
    };
    // Both versions parsed, but either label may still be withheld (a
    // credential-shaped or over-long label): degrade to unknown without
    // echoing it, so the compare path below only ever embeds safe labels and
    // the update command is generated only from a safe id with safe labels.
    let Some(admitted) = admitted_label else {
        return unknown_row(
            runtime_id.to_owned(),
            None,
            reviewed_label,
            REASON_ADMITTED_VERSION_UNSAFE,
            format!("{runtime_id} admitted version cannot be shown"),
            format!("{runtime_id} 的已核准版本無法顯示"),
        );
    };
    let Some(reviewed) = reviewed_label else {
        return unknown_row(
            runtime_id.to_owned(),
            Some(admitted),
            None,
            REASON_REVIEWED_VERSION_UNSAFE,
            format!("{runtime_id} reviewed version cannot be shown"),
            format!("{runtime_id} 的已審核版本無法顯示"),
        );
    };
    match compare_for(runtime_id, admitted_raw, reviewed_raw) {
        Ordering::Less => {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["setup", "fetch"])
                    .flag("runtime", runtime_id)
                    .to_string();
            RuntimeUpdateCheck {
                runtime_id: runtime_id.to_owned(),
                status: UpdateStatus::UpdateAvailable {
                    admitted: admitted.clone(),
                    reviewed: reviewed.clone(),
                },
                admitted: Some(admitted.clone()),
                reviewed: Some(reviewed.clone()),
                command: Some(command.clone()),
                reason: None,
                message: format!(
                    "{runtime_id} {admitted} -> {reviewed} update available; run: {command}"
                ),
                message_zh_tw: format!(
                    "{runtime_id} {admitted} -> {reviewed} 有可用更新；請執行：{command}"
                ),
            }
        }
        Ordering::Equal => RuntimeUpdateCheck {
            runtime_id: runtime_id.to_owned(),
            status: UpdateStatus::Current,
            admitted: Some(admitted.clone()),
            reviewed: Some(reviewed.clone()),
            command: None,
            reason: None,
            message: format!("{runtime_id} {admitted} matches reviewed {reviewed}"),
            message_zh_tw: format!("{runtime_id} {admitted} 與已審核版本 {reviewed} 相符"),
        },
        Ordering::Greater => RuntimeUpdateCheck {
            runtime_id: runtime_id.to_owned(),
            status: UpdateStatus::NewerThanTable,
            admitted: Some(admitted.clone()),
            reviewed: Some(reviewed.clone()),
            command: None,
            reason: None,
            message: format!("{runtime_id} {admitted} is newer than reviewed {reviewed}"),
            message_zh_tw: format!("{runtime_id} {admitted} 高於已審核版本 {reviewed}"),
        },
    }
}

/// Compare each `(runtime_id, admitted_version)` pair against the reviewed
/// table's version for `(os, arch)`.
pub fn check_admitted_updates(
    table_text: &str,
    os: &str,
    arch: &str,
    admitted: &[(&str, &str)],
) -> Result<Vec<RuntimeUpdateCheck>, WeftonError> {
    let reviewed = parse_reviewed_versions(table_text, os, arch)?;
    Ok(admitted
        .iter()
        .map(|(runtime_id, admitted_version)| {
            let table_version = reviewed.get(*runtime_id).map(String::as_str);
            compare_against_reviewed(runtime_id, admitted_version, table_version, os, arch)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::table::embedded_text;
    use super::*;

    fn sample_table(version: &str) -> String {
        serde_json::json!([{
            "runtime_id": "openai.codex",
            "channel": "stable",
            "version": version,
            "source_kind": "npm_tarball",
            "artifacts": [{
                "os": "linux",
                "arch": "x86_64",
                "url": "https://registry.npmjs.org/@openai/codex/-/codex.tgz",
                "sri": "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
                "triple": "x86_64-unknown-linux-musl",
                "windows": false,
                "max_bytes": 1024,
                "entry": "bin/codex"
            }]
        }])
        .to_string()
    }

    #[test]
    fn firstday_muse_updates_distinguish_builds_of_the_same_release() {
        let check = |current: &str, offered: &str| {
            compare_against_reviewed("meta.muse", current, Some(offered), "linux", "x86_64")
        };
        let (old, new) = ("1.4.14-R7309.1", "1.4.14-R8000.1");
        assert!(matches!(
            check(old, new).status,
            UpdateStatus::UpdateAvailable { .. }
        ));
        assert_eq!(check(new, old).status, UpdateStatus::NewerThanTable);
        assert_eq!(check(new, new).status, UpdateStatus::Current);
    }

    #[test]
    fn compares_current_update_available_newer_and_unknown() {
        let table = sample_table("0.2.0");
        let rows = check_admitted_updates(
            &table,
            "linux",
            "x86_64",
            &[
                ("openai.codex", "0.1.0"),
                ("openai.codex", "0.2.0"),
                ("openai.codex", "0.3.0"),
                ("openai.codex", "not-semver"),
                ("openai.codex", ""),
                ("other.cli", "1.0.0"),
            ],
        )
        .unwrap();
        assert_eq!(
            rows[0].status,
            UpdateStatus::UpdateAvailable {
                admitted: "0.1.0".into(),
                reviewed: "0.2.0".into(),
            }
        );
        assert_eq!(
            rows[0].command.as_deref(),
            Some("wefton setup fetch --runtime openai.codex")
        );
        assert_eq!(rows[1].status, UpdateStatus::Current);
        assert_eq!(rows[2].status, UpdateStatus::NewerThanTable);
        assert_eq!(
            rows[3].status,
            UpdateStatus::Unknown {
                reason: REASON_ADMITTED_VERSION_UNPARSEABLE.into()
            }
        );
        assert_eq!(
            rows[4].status,
            UpdateStatus::Unknown {
                reason: REASON_ADMITTED_VERSION_MISSING.into()
            }
        );
        assert_eq!(
            rows[5].status,
            UpdateStatus::Unknown {
                reason: REASON_NOT_IN_TABLE.into()
            }
        );
        // Platform mismatch also yields unknown (not current).
        let wrong_os =
            check_admitted_updates(&table, "windows", "x86_64", &[("openai.codex", "0.2.0")])
                .unwrap();
        assert_eq!(
            wrong_os[0].status,
            UpdateStatus::Unknown {
                reason: REASON_NOT_IN_TABLE.into()
            }
        );
    }

    #[test]
    fn unparseable_table_version_is_unknown_never_current() {
        let table = sample_table("invalid-version");
        let rows = check_admitted_updates(
            &table,
            "linux",
            "x86_64",
            &[
                ("openai.codex", "0.1.0"),
                ("openai.codex", "invalid-version"),
            ],
        )
        .unwrap();
        assert_eq!(
            rows[0].status,
            UpdateStatus::Unknown {
                reason: REASON_REVIEWED_VERSION_UNPARSEABLE.into()
            }
        );
        assert!(matches!(rows[1].status, UpdateStatus::Unknown { .. }));
    }

    /// A synthetic credential that passes the runtime-id charset rule, so
    /// only the scrubber stands between it and the output.
    const SYNTHETIC_CREDENTIAL: &str = "ghp\x5fABCDEFGHIJKLMNOPQRSTUVWX";

    fn row_json(row: &RuntimeUpdateCheck) -> String {
        let (text, _) =
            wefton_foundation::core_error::canonical_body_digest(&row.to_json_value()).unwrap();
        String::from_utf8(text).unwrap()
    }

    #[test]
    fn credential_shaped_values_are_never_echoed() {
        assert!(valid_runtime_id(SYNTHETIC_CREDENTIAL));
        let table = sample_table("0.2.0");
        // Credential as the admitted (registry) version: unparseable, omitted.
        let rows = check_admitted_updates(
            &table,
            "linux",
            "x86_64",
            &[("openai.codex", SYNTHETIC_CREDENTIAL)],
        )
        .unwrap();
        assert_eq!(
            rows[0].status,
            UpdateStatus::Unknown {
                reason: REASON_ADMITTED_VERSION_UNPARSEABLE.into()
            }
        );
        assert_eq!(rows[0].admitted, None);
        assert!(!row_json(&rows[0]).contains(SYNTHETIC_CREDENTIAL));

        // Credential as the reviewed (table) version: omitted.
        let evil_table = sample_table(SYNTHETIC_CREDENTIAL);
        let rows =
            check_admitted_updates(&evil_table, "linux", "x86_64", &[("openai.codex", "0.1.0")])
                .unwrap();
        assert_eq!(
            rows[0].status,
            UpdateStatus::Unknown {
                reason: REASON_REVIEWED_VERSION_UNPARSEABLE.into()
            }
        );
        assert_eq!(rows[0].reviewed, None);
        assert!(!row_json(&rows[0]).contains(SYNTHETIC_CREDENTIAL));

        // Credential as a registry id: the row cannot name it.
        let rows = check_admitted_updates(
            &table,
            "linux",
            "x86_64",
            &[(SYNTHETIC_CREDENTIAL, "0.1.0")],
        )
        .unwrap();
        assert_eq!(rows[0].runtime_id, "invalid");
        assert_eq!(rows[0].reason.as_deref(), Some(REASON_RUNTIME_ID_INVALID));
        assert!(!row_json(&rows[0]).contains(SYNTHETIC_CREDENTIAL));

        // Credential as a --runtime filter id: never echoed, in neither field
        // nor message.
        let row = not_admitted_row(SYNTHETIC_CREDENTIAL);
        assert_eq!(row.runtime_id, "invalid");
        assert_eq!(row.reason.as_deref(), Some(REASON_RUNTIME_ID_INVALID));
        assert!(!row_json(&row).contains(SYNTHETIC_CREDENTIAL));
    }

    #[test]
    fn unsafe_but_parsable_versions_degrade_without_echo() {
        // Valid semver that is still credential-shaped: the compare path must
        // not embed it in fields, messages or the update command.
        let unsafe_version = "0.1.0-sk-abcdefghijklmnop";
        assert!(parse_version(unsafe_version).is_ok());
        assert_ne!(
            scrub_secrets(unsafe_version, &held_value_registry()),
            unsafe_version
        );
        let table = sample_table("0.2.0");
        let rows = check_admitted_updates(
            &table,
            "linux",
            "x86_64",
            &[("openai.codex", unsafe_version)],
        )
        .unwrap();
        assert_eq!(
            rows[0].status,
            UpdateStatus::Unknown {
                reason: REASON_ADMITTED_VERSION_UNSAFE.into()
            }
        );
        assert_eq!(rows[0].admitted, None);
        assert_eq!(rows[0].command, None);
        assert!(rows[0].message.contains("cannot be shown"));
        assert!(rows[0].message_zh_tw.contains("無法顯示"));
        assert!(!row_json(&rows[0]).contains(unsafe_version));

        let evil_table = sample_table("0.3.0-sk-abcdefghijklmnop");
        let rows =
            check_admitted_updates(&evil_table, "linux", "x86_64", &[("openai.codex", "0.1.0")])
                .unwrap();
        assert_eq!(
            rows[0].status,
            UpdateStatus::Unknown {
                reason: REASON_REVIEWED_VERSION_UNSAFE.into()
            }
        );
        assert_eq!(rows[0].reviewed, None);
        assert_eq!(rows[0].command, None);
        assert!(!row_json(&rows[0]).contains("sk-abcdefghijklmnop"));
    }

    #[test]
    fn embedded_table_versions_all_parse() {
        let rows = check_admitted_updates(
            embedded_text(),
            "linux",
            "x86_64",
            &[
                ("openai.codex", "0.180.0"),
                ("github.copilot", "1.0.129"),
                ("xai.grok", "2.0.31"),
                ("meta.muse", "1.5.5-R11585.1"),
                ("pi.pi", "1.12.0"),
                ("google.agy", "1.6.7"),
            ],
        )
        .unwrap();
        assert!(
            rows.iter().all(|r| r.status == UpdateStatus::Current),
            "{rows:?}"
        );
    }
}
