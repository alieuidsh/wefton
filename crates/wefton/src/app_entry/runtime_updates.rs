//! Report only release metadata. The selected version never authorizes a
//! launch or installation. Setup must verify the actual closure and protocol.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;
use wefton_artifacts::native_release::acquire::check::{
    RuntimeUpdateCheck, UpdateStatus, check_admitted_updates, compare_against_reviewed,
};
use wefton_contracts::runtime_list::{
    LIST_EXPIRED, LIST_REJECTED, NOT_OFFERED, PLATFORM_UNREVIEWED, VENDOR_EVIDENCE_FAILED,
    refresh::{CACHE_INVALID, CACHE_ROLLBACK, ListSource, REPLAYED_RECENT, seconds_remaining},
    resolve::{Target, compare_for, parse_version, resolve_launch},
};
use wefton_feature_ports::plugins::ManifestEntry;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for;

use super::runtime_fetch::{LoadedList, RuntimeListInputs};
use super::setup_fetch_ports::check_inventory_rows;

pub(crate) struct Report {
    pub row: RuntimeUpdateCheck,
    evidence: BTreeMap<String, JsonValue>,
}

impl Report {
    pub fn json(&self) -> JsonValue {
        let mut value = self.row.to_json_value();
        if let JsonValue::Object(fields) = &mut value {
            fields.extend(self.evidence.clone());
        }
        value
    }
}

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn freshness(list: &LoadedList) -> &'static str {
    match list.source {
        ListSource::Floor => "limited",
        ListSource::Rejected => "rejected",
        _ if seconds_remaining(&list.merged, SystemTime::now()).is_some_and(|s| s > 0) => "valid",
        _ => "expired",
    }
}

// Resolve by digest exactly as at launch. A duplicate digest for another
// version cannot make that version selectable. Never consult local exceptions.
fn eligible<'a>(
    list: &'a LoadedList,
    target: &Target<'_>,
    excluded: &mut Option<&'static str>,
) -> Result<Option<&'a str>, &'static str> {
    if list.source == ListSource::Rejected {
        return Err(LIST_REJECTED);
    }
    if list.source == ListSource::Floor {
        return Ok(None);
    }
    if seconds_remaining(&list.merged, SystemTime::now()).is_none_or(|s| s <= 0) {
        return Err(LIST_EXPIRED);
    }
    let Some(block) = list.merged.block(target.runtime_id) else {
        return Ok(None);
    };
    if target.runtime_id == super::host_probe::RETIRED_RUNTIME_ID {
        return Err(NOT_OFFERED);
    }
    let mut candidates: Vec<_> = block
        .versions
        .iter()
        .filter_map(|v| {
            let platform = block.row(&v.version, target.os, target.arch)?;
            Some((v.version.as_str(), platform.executable.sha256.as_str()))
        })
        .collect();
    candidates.sort_by(|a, b| compare_for(target.runtime_id, b.0, a.0));
    for (version, hash) in candidates {
        // No local records are consulted here, so no npm keys are needed.
        let check = resolve_launch(
            &list.merged,
            &[],
            &[],
            "",
            None,
            target,
            hash,
            &|protocol| protocol_contract_for(protocol).is_some(),
        )
        .map_err(|e| e.reason)
        .and_then(|id| {
            if id.version != version {
                return Err(VENDOR_EVIDENCE_FAILED);
            }
            super::host_probe::catalog_agreement(block, hash, target.os, target.arch)
                .map_err(|e| e.0)
        });
        match check {
            Ok(()) => {
                if excluded.is_none()
                    && block.versions.iter().any(|v| {
                        compare_for(target.runtime_id, &v.version, version).is_gt()
                            && !v
                                .platforms
                                .iter()
                                .any(|p| p.os == target.os && p.arch == target.arch)
                    })
                {
                    *excluded = Some(PLATFORM_UNREVIEWED);
                }
                return Ok(Some(version));
            }
            Err(reason) => {
                excluded.get_or_insert(reason);
            }
        }
    }
    Err(excluded.unwrap_or(PLATFORM_UNREVIEWED))
}

fn local_messages(id: &str, version: &str) -> (String, String) {
    (
        format!(
            "{id} {version} has no matching reviewed download. To supply this version yourself, use --runtime-binary with the matching signed list."
        ),
        format!(
            "{id} {version} 沒有相符的已審核下載。若要自行提供此版本，請使用 --runtime-binary 與相符的已簽署清單。"
        ),
    )
}

pub(crate) fn local_command(id: &str) -> String {
    format!(
        "wefton setup --runtime {id} --runtime-binary \"$BIN\" --runtime-list-file \"$LIST\" --actor human:probe --json --data-dir \"$D\""
    )
}

/// The eligible version the reviewed table cannot supply: fetch
/// refuses before any transfer, and names the local way in.
pub(crate) fn local_only(
    list: &LoadedList,
    inputs: &RuntimeListInputs,
    table: &str,
    id: &str,
) -> Option<(String, String, String)> {
    let target = Target {
        runtime_id: id,
        os: inputs.os,
        arch: inputs.arch,
    };
    let version = eligible(list, &target, &mut None).ok()??;
    let row = check_admitted_updates(table, inputs.os, inputs.arch, &[(id, version)])
        .ok()?
        .pop()?;
    let label = row.admitted?;
    if row.reviewed.as_ref() == Some(&label) {
        return None;
    }
    let (en, zh) = local_messages(id, &label);
    Some((label, en, zh))
}

fn report(
    mut row: RuntimeUpdateCheck,
    list: &LoadedList,
    inputs: &RuntimeListInputs,
    upstream: Option<&Upstream>,
) -> Report {
    let id = row.runtime_id.clone();
    let target = Target {
        runtime_id: &id,
        os: inputs.os,
        arch: inputs.arch,
    };
    let platform = format!("{}/{}", inputs.os, inputs.arch);
    let mut evidence = BTreeMap::from([
        ("platform".into(), text(&platform)),
        ("source".into(), text(list.source.as_str())),
        ("freshness".into(), text(freshness(list))),
    ]);
    if list.source != ListSource::Rejected {
        evidence.insert(
            "sequence".into(),
            JsonValue::Number(JsonNumber::Unsigned(list.merged.sequence)),
        );
    }
    if !matches!(list.source, ListSource::Floor | ListSource::Rejected) {
        evidence.insert("issued_at".into(), text(&list.merged.issued_at));
        evidence.insert("expires_at".into(), text(&list.merged.expires_at));
    }
    if let Some((reason, detail)) = &list.notice {
        let notice = match detail.as_str() {
            "list sequence must increase" | CACHE_ROLLBACK | REPLAYED_RECENT => {
                "runtime_list_replayed"
            }
            CACHE_INVALID => "runtime_list_unverifiable",
            "fetched runtime list expired" => LIST_EXPIRED,
            "envelope: the signature does not verify" => "runtime_list_signature_invalid",
            _ => reason,
        };
        evidence.insert("notice".into(), text(notice));
    }
    let mut excluded = None;
    let selection = eligible(list, &target, &mut excluded);
    if let Some(reason) = excluded {
        evidence.insert("excluded_reason".into(), text(reason));
    }
    if let Some(admitted) = row.admitted.clone() {
        match selection {
            Ok(Some(version)) => {
                let table = row.reviewed.take();
                row =
                    compare_against_reviewed(&id, &admitted, Some(version), inputs.os, inputs.arch);
                if let Some(label) = &row.reviewed {
                    evidence.insert("target".into(), text(label));
                    if row.status == UpdateStatus::Current {
                        row.message = format!(
                            "{id} {admitted} matches the signed target for {platform} (sequence {})",
                            list.merged.sequence
                        );
                        row.message_zh_tw = format!(
                            "{id} {admitted} 與 {platform} 的簽署目標版本相符（序號 {}）",
                            list.merged.sequence
                        );
                    }
                    if matches!(row.status, UpdateStatus::UpdateAvailable { .. })
                        && table.as_ref() != Some(label)
                    {
                        let (en, zh) = local_messages(&id, label);
                        row.command = None;
                        row.message = format!("{admitted} -> {label} update available. {en}");
                        row.message_zh_tw = format!("{admitted} -> {label} 有可用更新。{zh}");
                    }
                }
                row.reviewed = table;
            }
            Ok(None) => {
                if let Some(label) = &row.reviewed
                    && parse_version(label).is_ok()
                {
                    evidence.insert("target".into(), text(label));
                }
                row.message.push_str(" (reviewed table only)");
                row.message_zh_tw.push_str("（僅比對已審核表格）");
            }
            Err(reason) => {
                row.status = UpdateStatus::Unknown {
                    reason: reason.into(),
                };
                row.reason = Some(reason.into());
                row.command = None;
                row.message =
                    format!("{id} cannot determine an eligible release for {platform} ({reason})");
                row.message_zh_tw = format!("{id} 無法判定 {platform} 的可用版本（{reason}）");
            }
        }
    }
    evidence.insert(
        "comparison".into(),
        text(match selection {
            Ok(Some(_)) => "signed_list",
            Ok(None) => "reviewed_table",
            Err(_) => "unavailable",
        }),
    );
    if id == "openai.codex" {
        append_upstream(&mut row, &mut evidence, upstream);
    }
    Report { row, evidence }
}

pub(crate) fn reports(
    data_dir: &Path,
    ids: &[String],
    table: &str,
    entries: &[ManifestEntry],
    inputs: &RuntimeListInputs,
    list: &LoadedList,
    upstream: Option<&Upstream>,
) -> Result<Vec<Report>, WeftonError> {
    let admitted = super::setup_fetch_ports::admitted_entries(entries);
    let mut reports = Vec::new();
    for check in check_inventory_rows(ids, table, entries, inputs.os, inputs.arch)? {
        let mut result = report(check, list, inputs, upstream);
        let row = &mut result.row;
        let id = &row.runtime_id;
        if super::runtime_install::FIRST_RELEASE.contains(&id.as_str())
            && let Some(entry) = admitted.iter().find(|entry| entry.id == *id)
            && !super::runtime_install::wefton_owned(data_dir, id, entry)
        {
            // The ordinary update message includes a command that would
            // change which copy is selected. Keep the comparison only.
            if row.command.take().is_some() {
                row.message = format!("{id} {} has an update available.", entry.plugin_version);
                row.message_zh_tw = format!("{id} {} 有可用更新。", entry.plugin_version);
            }
            row.message
                .push_str(" Wefton leaves this named path unchanged.");
            row.message_zh_tw.push_str(" Wefton 不會更動這個指定路徑。");
        }
        reports.push(result);
    }
    Ok(reports)
}

pub(crate) enum Upstream {
    Stable(String),
    Offline,
    Malformed,
}

#[cfg(any(target_os = "linux", windows))]
fn codex_stable(fetch: &dyn super::runtime_fetch::RuntimeFetchPort) -> Upstream {
    const LIMIT: u64 = 256 * 1024;
    let url = format!(
        "{}/@openai/codex/latest",
        super::runtime_evidence::NPM_REGISTRY
    );
    let Ok(bytes) = fetch.fetch(&url, LIMIT) else {
        return Upstream::Offline;
    };
    let parse = || {
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let doc: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        if doc["name"] != "@openai/codex" {
            return None;
        }
        let label = doc["version"].as_str()?;
        let version = parse_version(label).ok()?;
        (version.pre.is_empty() && version.build.is_empty() && version.to_string() == label)
            .then(|| label.to_owned())
    };
    parse().map_or(Upstream::Malformed, Upstream::Stable)
}

fn append_upstream(
    row: &mut RuntimeUpdateCheck,
    evidence: &mut BTreeMap<String, JsonValue>,
    upstream: Option<&Upstream>,
) {
    let mut info = BTreeMap::new();
    let status = match upstream {
        None => "not_checked",
        Some(Upstream::Offline) => "offline",
        Some(Upstream::Malformed) => "malformed",
        Some(Upstream::Stable(version)) => {
            info.insert("version".into(), text(version));
            if row.admitted.as_deref().is_some_and(|v| {
                parse_version(v).is_ok() && compare_for("openai.codex", version, v).is_gt()
            }) && !matches!(evidence.get("target"),Some(JsonValue::String(v)) if !compare_for("openai.codex", version, v).is_gt())
            {
                row.message
                    .push_str(&format!(". Codex stable {version} is pending verification"));
                row.message_zh_tw
                    .push_str(&format!("。Codex 穩定版 {version} 尚待驗證"));
                "pending_verification"
            } else {
                "observed"
            }
        }
    };
    info.insert("status".into(), text(status));
    info.insert("channel".into(), text("npm_stable"));
    evidence.insert("upstream".into(), JsonValue::Object(info));
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn refresh_updates(
    inputs: &RuntimeListInputs,
    state: &dyn wefton_state_ports::store::StatePorts,
    selected: bool,
) -> (LoadedList, Option<Upstream>) {
    // The maintenance pass already noted its event (except in dry-run, which
    // must not write); the fetch below records its own outcome.
    let list = super::runtime_fetch::refresh_list_at(inputs, state, SystemTime::now());
    let upstream = (selected
        && inputs
            .source
            .as_deref()
            .is_some_and(|s| s.starts_with("https://"))
        && wefton_plugins::registry::n01_registry_file::inventory(state.filesystem()).is_ok_and(
            |entries| {
                super::setup_fetch_ports::admitted_entries(&entries)
                    .iter()
                    .any(|e| e.id == "openai.codex")
            },
        ))
    .then(|| codex_stable(inputs.fetch.as_ref()));
    (list, upstream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_contracts::runtime_list::{
        HELPER_UNVERIFIED, VERSION_DOWNGRADE, VERSION_REVOKED, document::DenyEntry,
        production_floor,
    };

    #[test]
    fn trusted_update_platform_policy_and_numeric_order() {
        let mut list = LoadedList {
            merged: production_floor().unwrap(),
            source: ListSource::Cached,
            notice: None,
        };
        let rows = &mut list.merged.clis[0].versions;
        let template = rows[0].clone();
        rows.clear();
        for (os, version, digit) in [
            ("windows", "0.179.0", 'a'),
            ("linux", "0.1000.0", 'b'),
            ("linux", "0.999.0", 'c'),
        ] {
            let mut v = template.clone();
            v.version = version.into();
            v.platforms.retain(|p| p.os == os);
            v.platforms[0].executable.sha256 = digit.to_string().repeat(64);
            rows.push(v);
        }
        let linux = Target {
            runtime_id: "openai.codex",
            os: "linux",
            arch: "x86_64",
        };
        let windows = Target {
            os: "windows",
            ..linux
        };
        assert_eq!(eligible(&list, &linux, &mut None), Ok(Some("0.1000.0")));
        assert_eq!(eligible(&list, &windows, &mut None), Ok(Some("0.179.0")));
        assert_eq!(
            eligible(
                &list,
                &Target {
                    arch: "aarch64",
                    ..linux
                },
                &mut None
            ),
            Err(PLATFORM_UNREVIEWED)
        );
        list.merged.deny.push(DenyEntry {
            runtime_id: linux.runtime_id.into(),
            version: None,
            executable_sha256: Some("b".repeat(64)),
        });
        let mut excluded = None;
        assert_eq!(eligible(&list, &linux, &mut excluded), Ok(Some("0.999.0")));
        assert_eq!(excluded, Some(VERSION_REVOKED));
        list.merged.deny.clear();
        list.merged.clis[0].min_version = "0.1001.0".into();
        assert_eq!(eligible(&list, &linux, &mut None), Err(VERSION_DOWNGRADE));
        list.merged.clis[0].min_version = "0.1000.0".into();
        list.merged.clis[0].versions[1].platforms[0].helpers.clear();
        assert_eq!(eligible(&list, &linux, &mut None), Err(HELPER_UNVERIFIED));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn upstream_accepts_only_bounded_stable_codex_metadata() {
        use super::super::runtime_test_support::FakeFetch;
        let fetch = FakeFetch::default();
        let url = "https://registry.npmjs.org/@openai/codex/latest";
        assert!(matches!(codex_stable(&fetch), Upstream::Offline));
        for bytes in [
            br#"{"name":"other","version":"0.178.0"}"#.to_vec(),
            br#"{"name":"@openai/codex","version":"0.178.0-rc.1"}"#.to_vec(),
            b"bad".to_vec(),
            vec![0; 256 * 1024 + 1],
        ] {
            fetch.serve(url, bytes);
            assert!(matches!(codex_stable(&fetch), Upstream::Malformed));
        }
        assert_eq!(fetch.calls(), [url; 5]);
    }
}
