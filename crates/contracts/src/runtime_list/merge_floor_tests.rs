use super::*;
use crate::runtime_list::document::DenyEntry;
use crate::runtime_list::refresh::{self, Fetched, ListSource, PreviousList};
use crate::runtime_list::resolve::{Target, resolve_launch};
use crate::runtime_list::{VERSION_REVOKED, production_floor};
use std::time::{Duration, UNIX_EPOCH};

fn denied_floor() -> (ListDocument, ListDocument) {
    let floor = production_floor().unwrap();
    let mut document = floor.clone();
    document.sequence = 1;
    document.issued_at = "2026-11-22T00:00:00Z".into();
    document.expires_at = "2026-12-22T00:00:00Z".into();
    document.deny.push(DenyEntry {
        runtime_id: "openai.codex".into(),
        version: Some("0.163.0".into()),
        executable_sha256: None,
    });
    (floor, document)
}

#[test]
fn signed_deny_overrides_but_preserves_floor_row() {
    let (floor, document) = denied_floor();
    let merged = merge(&floor, Some(&document));
    let hash = &floor.clis[0].versions[0]
        .platforms
        .iter()
        .find(|p| p.os == "linux")
        .unwrap()
        .executable
        .sha256;
    let target = Target {
        runtime_id: "openai.codex",
        os: "linux",
        arch: "x86_64",
    };
    assert_eq!(
        resolve_launch(
            &merged,
            &[],
            &[],
            "/data",
            Some("machine"),
            &target,
            hash,
            &|_| true
        )
        .unwrap_err()
        .reason,
        VERSION_REVOKED
    );
    assert!(merged.clis[0].row("0.163.0", "linux", "x86_64").is_some());
}

#[test]
fn cached_deny_is_not_removed_by_refresh_or_offline_fallback() {
    let (floor, old) = denied_floor();
    let mut newer = old.clone();
    newer.sequence = 2;
    newer.deny.clear();
    let now = UNIX_EPOCH + Duration::from_secs(1_795_392_000);
    let choose = |bytes: &[u8]| {
        Ok(if bytes == b"old" {
            old.clone()
        } else {
            newer.clone()
        })
    };
    let previous = || PreviousList {
        envelope: Some(b"old"),
        sequence: Some(1),
        transactional: true,
    };
    let refreshed = refresh::select(
        floor.sequence,
        choose,
        Fetched::Bytes(b"new".to_vec()),
        now,
        true,
        previous(),
        None,
    );
    assert_eq!(refreshed.source, ListSource::Cached);
    assert_eq!(refreshed.document.unwrap().deny, old.deny);
    let offline = refresh::select(
        floor.sequence,
        choose,
        Fetched::Failed("offline".into()),
        now,
        true,
        previous(),
        None,
    );
    assert_eq!(offline.document.unwrap().deny, old.deny);
    let later = UNIX_EPOCH + Duration::from_secs(1_799_000_000);
    let expired = refresh::select(
        floor.sequence,
        choose,
        Fetched::Failed("offline".into()),
        later,
        true,
        previous(),
        None,
    );
    assert_eq!(expired.source, ListSource::Rejected);
}
