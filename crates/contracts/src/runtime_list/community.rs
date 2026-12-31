//! Community (unverified) launch resolution.
//!
//! Pure pre-spawn checks for `unverified.*` runtimes admitted through
//! `runtime community add`. This module never touches the signed-list
//! resolution path (`resolve_launch` stays independent of community
//! records, invariant I4), and it starts no process: any failure means
//! the caller must not spawn (invariant I2).

/// One `community-admissions.json` record (written only by community add/remove).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityAdmissionRecord {
    pub runtime_id: String,
    pub manifest_sha256: String,
    pub executable_sha256: String,
    pub pinned_files: Vec<(String, String)>,
    pub os: String,
    pub arch: String,
    pub data_dir_identity: String,
    pub machine_id: String,
    pub agent_name: String,
    /// Canonical absolute path of the pinned binary at add time (the
    /// one admission record carries it; consumers never re-derive it).
    pub binary_path: String,
    pub models: Vec<String>,
    pub protocol_version: u32,
    /// Probed runtime version at add time.
    pub version: String,
    /// Actor that accepted the community runtime (`human:<name>`).
    pub actor: String,
    /// The fixed community warning the actor accepted.
    pub accepted_warning: String,
    /// Admission time (RFC 3339 text, as recorded by the add command).
    pub admitted_at: String,
}

/// Live values measured at open time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityLaunchCurrent {
    pub runtime_id: String,
    pub os: String,
    pub arch: String,
    pub data_dir_identity: String,
    pub machine_id: String,
    pub executable_sha256: String,
    pub pinned_files: Vec<(String, String)>,
    pub manifest_sha256: String,
    /// A signed-list deny rule matches this id (or `unverified.any`) + hash.
    pub denied: bool,
    /// A verified signed-list row now covers this id or executable hash.
    pub now_verified: bool,
}

/// Successful community launch identity. `admission` is always
/// `"community"` and is distinct from signed/local_verified/user_confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityLaunch {
    pub evidence_hash: String,
    pub models: Vec<String>,
    pub runtime_id: String,
    pub admission: &'static str,
    pub agent_name: String,
    pub binary_path: String,
    pub protocol_version: u32,
}

/// Stable refusal with EN + zh-TW text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityRefusal {
    pub reason: &'static str,
    pub message: String,
}

/// The label every community runtime carries, and what an admission made before the
/// confirmation below recorded: such a record still launches offline, never with a network.
pub const COMMUNITY_WARNING: &str =
    "This runtime is community / unverified; its output has not been verified.";

/// The confirmation's number: every sentence a person confirmed carries one, and the
/// record keeps the sentence. A confirmation of an earlier number stays good for what it
/// covered (offline turns start as before); only a full network asks for the current number
/// again, with one sentence saying why. A changed sentence never stops a turn it does not
/// concern.
pub const COMMUNITY_CONSENT_VERSION: u32 = 3;

/// The v1 confirmation (before the reach disclosure): what records admitted earlier carry.
/// Still launches offline, never with a network.
pub const COMMUNITY_CONSENT_V1: &str = "This runtime is community / unverified: neither wefton nor a vendor has checked it. In a project it can read the project and this computer's files except home folders, the temporary folder and the protected list (from home folders only the project, the tool chains it uses and folders you opened). It uses the project's network, which is full unless you set it to none, so it can send what it reads and can reach servers on this computer. In the project it writes only in its worktree.";

/// The v2 confirmation (round 1: loopback plus the desktop/session-bus scoping note, without
/// other services). Still launches offline, never with a network.
pub const COMMUNITY_CONSENT_V2: &str = "This runtime is community / unverified: neither wefton nor a vendor has checked it. In a project it can read the project and this computer's files except home folders, the temporary folder and the protected list (from home folders only the project, the tool chains it uses and folders you opened). It uses the project's network, which is full unless you set it to none, so it can send what it reads and can reach servers on this computer. On the full network that means loopback servers, plus abstract-socket services (desktop, session bus) where the kernel cannot scope them. In the project it writes only in its worktree.";

/// The same confirmation from when a sandbox could read more of the computer. Who
/// confirmed that has confirmed today's smaller reach too.
pub const COMMUNITY_CONSENT_WIDER: &str = "This runtime is community / unverified: neither wefton nor a vendor has checked it. In a project it can read the project and this computer's files except home folders, the temporary folder and the protected list (from home folders only the project, the tool chains it uses and folders you opened). It uses the project's network, which is full unless you set it to none, so it can send what it reads and can reach servers on this computer. On the full network that means loopback servers, plus abstract-socket services such as desktop, session bus and other services of the same user where the kernel cannot scope them. In the project it writes only in its worktree.";

/// What a person confirms when they add a community runtime, and what the record keeps. It
/// states what the sandbox does; change it when the sandbox changes, and every person is asked
/// again before the runtime gets a network.
pub const COMMUNITY_CONSENT: &str = "This runtime is community / unverified: neither wefton nor a vendor has checked it. In a project it can read the project, the tools the project uses, the files and folders you opened for it, and this computer's system folders; nothing else of this computer is in its sandbox. It uses the project's network, which is full unless you set it to none, so it can send what it reads and can reach servers on this computer. On the full network that means loopback servers, plus abstract-socket services such as desktop, session bus and other services of the same user where the kernel cannot scope them. In the project it writes only in its worktree.";

/// [`COMMUNITY_CONSENT`] in Traditional Chinese.
pub const COMMUNITY_CONSENT_ZH_TW: &str = "這是社群（未驗證）執行環境：wefton 與供應商都沒有檢查過它。在專案中，它可以讀取專案、專案用到的工具、你為它開放的檔案與資料夾，以及這台電腦的系統資料夾；這台電腦的其他內容都不在它的沙盒裡。它使用專案的網路；除非你把專案網路設為 none，否則是完整網路，所以它能把讀到的內容送出去，也能連到本機上的伺服器。在完整網路下，這是指本機 loopback 伺服器；在核心無法隔離抽象 socket 的電腦上，還包括桌面、工作階段匯流排等同一使用者的其他抽象 socket 服務。在專案中它只能寫入自己的工作區。";

/// Whether the person who admitted this runtime confirmed that it may use a network.
pub fn network_confirmed(record: &CommunityAdmissionRecord) -> bool {
    consent_version(&record.accepted_warning) == Some(COMMUNITY_CONSENT_VERSION)
}

/// Which confirmation number `accepted` carries, if it is a confirmation at all. The
/// pre-confirmation label ([`COMMUNITY_WARNING`]) is not one.
pub fn consent_version(accepted: &str) -> Option<u32> {
    if [COMMUNITY_CONSENT, COMMUNITY_CONSENT_WIDER].contains(&accepted) {
        Some(COMMUNITY_CONSENT_VERSION)
    } else if accepted == COMMUNITY_CONSENT_V2 {
        Some(2)
    } else if accepted == COMMUNITY_CONSENT_V1 {
        Some(1)
    } else {
        None
    }
}

/// Whether the record carries an older confirmation: it still launches offline, but a full
/// network asks for the current confirmation again.
pub fn confirmation_outdated(record: &CommunityAdmissionRecord) -> bool {
    consent_version(&record.accepted_warning)
        .is_some_and(|version| version < COMMUNITY_CONSENT_VERSION)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// ACP companions are mounted beside the executable in both sandboxes.
pub fn valid_pin_relpath(rel: &str) -> bool {
    !matches!(rel, "" | "." | ".." | "candidate" | "codex" | "acp")
        && !rel.contains(['/', '\\', ':', '\0'])
}

pub fn valid_pins<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    names
        .into_iter()
        .all(|name| valid_pin_relpath(name) && seen.insert(name))
}

/// Complete-record validation shared by parse and launch:
/// every evidence field must be present and well-formed.
fn valid_admitted_at(value: &str) -> bool {
    if let Some(secs) = value.strip_prefix("unix:") {
        return secs.bytes().all(|c| c.is_ascii_digit()) && secs.parse::<u64>().is_ok();
    }
    if !value.is_ascii() || value.len() < 20 {
        return false;
    }
    let (date, zone) = value.split_at(19);
    if super::document::utc_seconds(&format!("{date}Z")).is_none() {
        return false;
    }
    let zone = if let Some(frac) = zone.strip_prefix('.') {
        let suffix = frac.trim_start_matches(|c: char| c.is_ascii_digit());
        if suffix.len() == frac.len() {
            return false;
        }
        suffix
    } else {
        zone
    };
    zone == "Z"
        || (zone.len() == 6
            && matches!(zone.as_bytes()[0], b'+' | b'-')
            && zone.as_bytes()[3] == b':'
            && [1, 2, 4, 5]
                .iter()
                .all(|&n| zone.as_bytes()[n].is_ascii_digit())
            && &zone[1..3] <= "23"
            && &zone[4..6] <= "59")
}

fn record_is_complete(record: &CommunityAdmissionRecord) -> bool {
    let slug_ok = record
        .runtime_id
        .strip_prefix("unverified.")
        .is_some_and(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
                && !s.starts_with('.')
                && !s.ends_with('.')
        });
    slug_ok
        && is_sha256(&record.manifest_sha256)
        && is_sha256(&record.executable_sha256)
        && valid_pins(record.pinned_files.iter().map(|(name, _)| name.as_str()))
        && record.pinned_files.iter().all(|(_, sha)| is_sha256(sha))
        && record.binary_path.starts_with('/')
        && !record.binary_path.contains('\0')
        && !record.os.is_empty()
        && !record.arch.is_empty()
        && !record.data_dir_identity.is_empty()
        && !record.machine_id.is_empty()
        && !record.agent_name.trim().is_empty()
        && record
            .models
            .iter()
            .all(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
        && record.protocol_version > 0
        && !record.version.trim().is_empty()
        && !record.version.contains(char::is_whitespace)
        && record
            .actor
            .strip_prefix("human:")
            .is_some_and(|n| !n.trim().is_empty() && !n.contains(char::is_whitespace))
        && (consent_version(&record.accepted_warning).is_some()
            || record.accepted_warning == COMMUNITY_WARNING)
        && valid_admitted_at(&record.admitted_at)
}

fn refusal(reason: &'static str, en: &str, zh: &str) -> CommunityRefusal {
    CommunityRefusal {
        reason,
        message: format!("{en} / {zh}"),
    }
}

/// Checks 1-5 of admission in order. The final check (agentInfo/protocol handshake)
/// happens after initialize in the driver and closes the process tree.
pub fn resolve_community_launch(
    record: &CommunityAdmissionRecord,
    current: &CommunityLaunchCurrent,
) -> Result<CommunityLaunch, CommunityRefusal> {
    if !record_is_complete(record) {
        return Err(refusal(
            "selected_launch_unverified",
            "community admission record is incomplete",
            "社群加入紀錄不完整",
        ));
    }
    if current.runtime_id != record.runtime_id
        || current.os != record.os
        || current.arch != record.arch
        || current.data_dir_identity != record.data_dir_identity
        || current.machine_id != record.machine_id
    {
        return Err(refusal(
            "selected_launch_unverified",
            "community launch does not match its admission record",
            "社群啟動與其加入紀錄不符",
        ));
    }
    if current.executable_sha256 != record.executable_sha256
        || current.pinned_files != record.pinned_files
    {
        return Err(refusal(
            "runtime_binary_changed",
            "runtime binary changed since admission; re-run runtime community add",
            "執行檔在加入後被更換；請重新執行 runtime community add",
        ));
    }
    if current.manifest_sha256 != record.manifest_sha256 {
        return Err(refusal(
            "community_manifest_changed",
            "community manifest changed since admission",
            "社群 manifest 在加入後被更換",
        ));
    }
    if current.denied {
        return Err(refusal(
            "runtime_version_revoked",
            "this runtime version is revoked",
            "此 runtime 版本已被撤銷",
        ));
    }
    if current.now_verified {
        return Err(refusal(
            "community_now_verified",
            "this runtime is now verified; use normal setup",
            "此 runtime 已成為已驗證級；請改走一般 setup",
        ));
    }
    Ok(CommunityLaunch {
        evidence_hash: wefton_foundation::sha256_hex(&render_community_admissions(
            std::slice::from_ref(record),
        )),
        runtime_id: record.runtime_id.clone(),
        admission: "community",
        agent_name: record.agent_name.clone(),
        binary_path: record.binary_path.clone(),
        models: record.models.clone(),
        protocol_version: record.protocol_version,
    })
}

/// Render admission records as the `community-admissions.json` document.
pub fn render_community_admissions(records: &[CommunityAdmissionRecord]) -> Vec<u8> {
    let items: Vec<serde_json::Value> = records
        .iter()
        .map(|r| {
            serde_json::json!({
                "runtime_id": r.runtime_id,
                "manifest_sha256": r.manifest_sha256,
                "executable_sha256": r.executable_sha256,
                "pinned_files": r.pinned_files.iter().map(|(relpath, sha256)| serde_json::json!({"relpath": relpath, "path":std::path::Path::new(&r.binary_path).with_file_name(relpath), "sha256": sha256})).collect::<Vec<_>>(),
                "os": r.os,
                "arch": r.arch,
                "data_dir_identity": r.data_dir_identity,
                "machine_id": r.machine_id,
                "agent_name": r.agent_name,
                "binary_path": r.binary_path,
                "models": r.models, "protocol_version": r.protocol_version,
                "version": r.version,
                "actor": r.actor,
                "accepted_warning": r.accepted_warning,
                "admitted_at": r.admitted_at,
            })
        })
        .collect();
    serde_json::to_vec(&serde_json::Value::Array(items)).unwrap_or_default()
}

/// Parse a `community-admissions.json` document.
pub fn parse_community_admissions(
    bytes: &[u8],
) -> Result<Vec<CommunityAdmissionRecord>, CommunityRefusal> {
    let invalid = || {
        refusal(
            "community_manifest_changed",
            "community admissions are invalid",
            "社群加入紀錄無效",
        )
    };
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let items = value.as_array().ok_or_else(invalid)?;
    let mut out = Vec::new();
    for item in items {
        let obj = item.as_object().ok_or_else(invalid)?;
        let req_text = |key: &str| -> Result<String, CommunityRefusal> {
            obj.get(key)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(invalid)
        };
        // pinned_files: [{relpath, sha256}] objects (legacy [path, hash]
        // pairs still parse); any malformed row refuses the whole file.
        let rows = obj
            .get("pinned_files")
            .and_then(|v| v.as_array())
            .ok_or_else(invalid)?;
        let mut pinned = Vec::new();
        for row in rows {
            let pair = if let Some(o) = row.as_object() {
                (
                    o.get("relpath")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(invalid)?
                        .to_owned(),
                    o.get("sha256")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(invalid)?
                        .to_owned(),
                )
            } else if let Some(a) = row.as_array() {
                match (
                    a.first().and_then(|v| v.as_str()),
                    a.get(1).and_then(|v| v.as_str()),
                ) {
                    (Some(r), Some(h)) if !r.is_empty() && !h.is_empty() && a.len() == 2 => {
                        (r.to_owned(), h.to_owned())
                    }
                    _ => return Err(invalid()),
                }
            } else {
                return Err(invalid());
            };
            if let Some(path) = row.get("path")
                && Some(
                    std::path::Path::new(req_text("binary_path")?.as_str())
                        .with_file_name(&pair.0)
                        .as_path(),
                ) != path.as_str().map(std::path::Path::new)
            {
                return Err(invalid());
            }
            pinned.push(pair);
        }
        let protocol = obj
            .get("protocol_version")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?;
        let record = CommunityAdmissionRecord {
            runtime_id: req_text("runtime_id")?,
            manifest_sha256: req_text("manifest_sha256")?,
            executable_sha256: req_text("executable_sha256")?,
            pinned_files: pinned,
            os: req_text("os")?,
            arch: req_text("arch")?,
            data_dir_identity: req_text("data_dir_identity")?,
            machine_id: req_text("machine_id")?,
            agent_name: req_text("agent_name")?,
            binary_path: obj
                .get("binary_path")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned(),
            models: match obj.get("models") {
                None => vec![],
                Some(value) => {
                    serde_json::from_value::<Vec<String>>(value.clone()).map_err(|_| invalid())?
                }
            },
            protocol_version: protocol,
            version: req_text("version")?,
            actor: req_text("actor")?,
            accepted_warning: req_text("accepted_warning")?,
            admitted_at: req_text("admitted_at")?,
        };
        if !record_is_complete(&record)
            || out
                .iter()
                .any(|r: &CommunityAdmissionRecord| r.runtime_id == record.runtime_id)
        {
            return Err(invalid());
        }
        out.push(record);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(accepted: &str) -> CommunityAdmissionRecord {
        CommunityAdmissionRecord {
            runtime_id: "unverified.demo".into(),
            manifest_sha256: "a".repeat(64),
            executable_sha256: "b".repeat(64),
            pinned_files: vec![],
            os: "linux".into(),
            arch: "x86_64".into(),
            data_dir_identity: "/data".into(),
            machine_id: "machine".into(),
            agent_name: "demo".into(),
            binary_path: "/opt/demo".into(),
            models: vec![],
            protocol_version: 1,
            version: "1.0.0".into(),
            actor: "human:ann".into(),
            accepted_warning: accepted.into(),
            admitted_at: "unix:1".into(),
        }
    }

    fn current(record: &CommunityAdmissionRecord) -> CommunityLaunchCurrent {
        CommunityLaunchCurrent {
            runtime_id: record.runtime_id.clone(),
            os: record.os.clone(),
            arch: record.arch.clone(),
            data_dir_identity: record.data_dir_identity.clone(),
            machine_id: record.machine_id.clone(),
            executable_sha256: record.executable_sha256.clone(),
            pinned_files: vec![],
            manifest_sha256: record.manifest_sha256.clone(),
            denied: false,
            now_verified: false,
        }
    }

    #[test]
    fn consent_sentences_name_the_same_reach_in_both_languages() {
        // Pinned: both languages name loopback servers, abstract-socket
        // services such as desktop and session bus, and other services of
        // the same user. Red when a part is dropped; the anchors catch a
        // swapped pair.
        assert!(COMMUNITY_CONSENT.starts_with("This runtime is community"));
        assert!(COMMUNITY_CONSENT.is_ascii());
        assert!(COMMUNITY_CONSENT_ZH_TW.contains("社群"));
        for part in [
            "loopback",
            "abstract-socket",
            "desktop",
            "session bus",
            "other services of the same user",
            "where the kernel cannot scope them",
        ] {
            assert!(COMMUNITY_CONSENT.contains(part), "EN lost {part:?}");
        }
        for part in [
            "loopback",
            "抽象 socket",
            "桌面",
            "工作階段匯流排",
            "同一使用者",
            "其他",
            "無法隔離抽象 socket",
        ] {
            assert!(
                COMMUNITY_CONSENT_ZH_TW.contains(part),
                "zh-TW lost {part:?}"
            );
        }
        assert_ne!(COMMUNITY_CONSENT, COMMUNITY_CONSENT_ZH_TW);
    }

    #[test]
    fn consent_versions_stay_good_for_what_they_covered() {
        // Every sentence a person confirmed carries a number; an earlier
        // number still resolves (offline starts as before) but never
        // grants the full network.
        assert_eq!(COMMUNITY_CONSENT_VERSION, 3);
        assert_eq!(consent_version(COMMUNITY_CONSENT), Some(3));
        assert_eq!(consent_version(COMMUNITY_CONSENT_V2), Some(2));
        assert_eq!(consent_version(COMMUNITY_CONSENT_V1), Some(1));
        assert_eq!(consent_version(COMMUNITY_WARNING), None);
        assert_eq!(consent_version("bogus"), None);
        for accepted in [
            COMMUNITY_CONSENT,
            COMMUNITY_CONSENT_V2,
            COMMUNITY_CONSENT_V1,
            COMMUNITY_WARNING,
        ] {
            let rec = record(accepted);
            assert!(
                resolve_community_launch(&rec, &current(&rec)).is_ok(),
                "{accepted:?} still resolves"
            );
        }
        let bad = record("bogus");
        assert!(resolve_community_launch(&bad, &current(&bad)).is_err());
        assert!(network_confirmed(&record(COMMUNITY_CONSENT)));
        for accepted in [
            COMMUNITY_CONSENT_V2,
            COMMUNITY_CONSENT_V1,
            COMMUNITY_WARNING,
        ] {
            let rec = record(accepted);
            assert!(!network_confirmed(&rec), "{accepted:?} grants no network");
        }
        assert!(confirmation_outdated(&record(COMMUNITY_CONSENT_V1)));
        assert!(confirmation_outdated(&record(COMMUNITY_CONSENT_V2)));
        assert!(!confirmation_outdated(&record(COMMUNITY_CONSENT)));
        assert!(!confirmation_outdated(&record(COMMUNITY_WARNING)));
    }
}
