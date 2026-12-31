use wefton_transports::runtime_identity::{
    RuntimeIdentity, RuntimeIdentityTable, production_table,
};
use wefton_transports::session_rpc::reviewed_codex_identity;

#[test]
fn rt1_production_has_codex_only() {
    let table = production_table();
    let codex = table.lookup("openai.codex").unwrap();
    assert_eq!(codex.runtime_version, "0.180.0");
    assert_eq!(codex.binary_hash, reviewed_codex_identity().binary_hash);
    let pi = table.lookup("pi.pi").expect("reviewed pi row");
    assert_eq!(pi.runtime_version, "1.12.0");
    assert_eq!(
        pi.binary_hash,
        "2d007aff676b071f630ec3e4f9aa8a2cff265a284cc83eac3a421e041bac6dbe"
    );
}

#[test]
fn rt1_from_json_adds_row() {
    let hash = "a".repeat(64);
    let json = serde_json::json!([{ "runtime_id": "pi.pi", "runtime_version": "1", "os": "linux", "arch": "x86_64", "binary_hash": hash, "schema_hash": "schema", "protocol_id": "pi.pi.acp.v1" }]);
    let table = RuntimeIdentityTable::from_json(&json.to_string()).unwrap();
    assert_eq!(
        table.lookup("pi.pi").unwrap(),
        &RuntimeIdentity {
            runtime_id: "pi.pi".into(),
            runtime_version: "1".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            binary_hash: hash,
            schema_hash: Some("schema".into()),
            protocol_id: Some("pi.pi.acp.v1".into())
        }
    );
    let bare = serde_json::json!([{ "runtime_id": "pi.pi", "runtime_version": "1", "os": "linux", "arch": "x86_64", "binary_hash": "a".repeat(64) }]);
    assert_eq!(
        RuntimeIdentityTable::from_json(&bare.to_string())
            .unwrap()
            .lookup("pi.pi")
            .unwrap()
            .protocol_id,
        None
    );
}

#[test]
fn rt1_from_json_refuses_bad_rows() {
    let hash = "a".repeat(64);
    let row = serde_json::json!({"runtime_id":"pi.pi", "runtime_version":"1", "os":"linux", "arch":"x86_64", "binary_hash":hash});
    let mut shadow = row.clone();
    shadow["runtime_id"] = "openai.codex".into();
    shadow["os"] = std::env::consts::OS.into();
    shadow["arch"] = std::env::consts::ARCH.into();
    let mut short = row.clone();
    short["binary_hash"] = "a".repeat(63).into();
    let mut uppercase = row.clone();
    uppercase["binary_hash"] = "A".repeat(64).into();
    let mut empty = row.clone();
    empty["runtime_version"] = "".into();
    let mut no_os = row.clone();
    no_os.as_object_mut().unwrap().remove("os");
    let mut no_arch = row.clone();
    no_arch.as_object_mut().unwrap().remove("arch");
    let mut empty_protocol = row.clone();
    empty_protocol["protocol_id"] = "".into();
    for (rows, field) in [
        (vec![row.clone(), row], "runtime_id"),
        (vec![shadow], "runtime_id"),
        (vec![short], "binary_hash"),
        (vec![uppercase], "binary_hash"),
        (vec![empty], "runtime_version"),
        (vec![no_os], "os"),
        (vec![no_arch], "arch"),
        (vec![empty_protocol], "protocol_id"),
    ] {
        let error =
            RuntimeIdentityTable::from_json(&serde_json::to_string(&rows).unwrap()).unwrap_err();
        let rendered = format!("{error:?}");
        assert_eq!(
            wefton_foundation::core_error::error_code_text(error.code),
            "INVALID_INPUT"
        );
        assert!(error.message.contains(field));
        assert!(!rendered.contains(&hash));
        assert!(!rendered.contains(&"A".repeat(64)));
    }
}

#[test]
fn rt1_codex_row_equals_reviewed_identity() {
    assert_eq!(
        production_table().entries()[0],
        RuntimeIdentity::from(&reviewed_codex_identity())
    );
}

#[test]
fn rtpin_identity_rows() {
    let table = production_table();
    let ids: Vec<&str> = table.ids().collect();
    assert_eq!(
        ids,
        [
            "openai.codex",
            "xai.grok",
            "meta.muse",
            "github.copilot",
            "github.copilot",
            "google.agy",
            "pi.pi"
        ]
    );
    let expected = [
        (
            "xai.grok",
            "2.0.31",
            "linux",
            "x86_64",
            "096dcc26c625c745dc045761b5ca3025c2c95b954f049af1de4b4af6ec6287fc",
            Some("xai.grok.acp.v1"),
        ),
        (
            "meta.muse",
            "1.5.5-R11585.1",
            "linux",
            "x86_64",
            "cd34211ca3e22a1847108c0ea2631a54f5e682b5c4ccda2312443685cde409af",
            Some("meta.muse.one-shot.v1"),
        ),
        (
            "github.copilot",
            "1.0.129",
            "linux",
            "x86_64",
            "d1eadd609a339dfd7131a677b375885dee1eeedf27fffe93c06a40d1db0a5bb3",
            Some("github.copilot.acp.v1"),
        ),
        (
            "github.copilot",
            "1.0.129",
            "windows",
            "x86_64",
            "6fbee884af6adbca811a089e1a450b00c6d20829dfe8d378e94157bda6068ed9",
            Some("github.copilot.acp.v1"),
        ),
        (
            "google.agy",
            "1.6.7",
            "linux",
            "x86_64",
            "aecc6f5f38c7b8176a3b8ce4e5bf43f400a07a23d81cd892cb24cfcf73ab2eb6",
            Some("google.agy.print.v1"),
        ),
        (
            "pi.pi",
            "1.12.0",
            "linux",
            "x86_64",
            "2d007aff676b071f630ec3e4f9aa8a2cff265a284cc83eac3a421e041bac6dbe",
            Some("pi.pi.one-shot.v1"),
        ),
    ];
    for (runtime_id, runtime_version, os, arch, binary_hash, protocol_id) in expected {
        let entry = table.lookup_platform(runtime_id, os, arch).unwrap();
        assert_eq!(entry.runtime_version, runtime_version, "{runtime_id}");
        assert_eq!(entry.binary_hash, binary_hash, "{runtime_id}");
        assert_eq!(entry.schema_hash, None, "{runtime_id}");
        assert_eq!(
            entry.protocol_id.as_deref(),
            protocol_id,
            "{runtime_id} reviewed protocol"
        );
    }
    assert_eq!(
        table.entries().len(),
        expected.len() + 1,
        "no row beyond Codex and the reviewed platform runtimes"
    );
}

#[test]
fn lnx_d17_copilot_linux_resolves_to_native_binary() {
    let table = production_table();
    let linux = table
        .lookup_platform("github.copilot", "linux", "x86_64")
        .expect("linux copilot entry");
    assert_eq!(linux.runtime_version, "1.0.129");
    assert_eq!(
        linux.binary_hash,
        "d1eadd609a339dfd7131a677b375885dee1eeedf27fffe93c06a40d1db0a5bb3"
    );
    assert_ne!(
        linux.binary_hash, "6fbee884af6adbca811a089e1a450b00c6d20829dfe8d378e94157bda6068ed9",
        "the npm-loader.js hash must not match on linux"
    );
    let windows = table
        .lookup_platform("github.copilot", "windows", "x86_64")
        .expect("windows copilot entry");
    assert_eq!(
        windows.binary_hash,
        "6fbee884af6adbca811a089e1a450b00c6d20829dfe8d378e94157bda6068ed9"
    );
    assert_eq!(
        (linux.os.as_str(), linux.arch.as_str()),
        ("linux", "x86_64")
    );
    assert_eq!(
        (windows.os.as_str(), windows.arch.as_str()),
        ("windows", "x86_64")
    );
    assert_ne!(linux.binary_hash, windows.binary_hash);
    let copilot_rows: Vec<_> = table
        .entries()
        .iter()
        .filter(|entry| entry.runtime_id == "github.copilot")
        .collect();
    assert_eq!(
        copilot_rows.len(),
        2,
        "exactly one reviewed row per platform"
    );
    assert!(
        table
            .lookup_platform("github.copilot", "macos", "aarch64")
            .is_none(),
        "an unreviewed platform has no row"
    );
}

#[test]
fn lnx_d17_table_requires_platform() {
    for entry in production_table().entries() {
        assert!(!entry.os.is_empty(), "{}", entry.runtime_id);
        assert!(!entry.arch.is_empty(), "{}", entry.runtime_id);
    }
    let hash = "b".repeat(64);
    let row = serde_json::json!({"runtime_id":"pi.pi", "runtime_version":"1", "arch":"x86_64", "binary_hash":hash});
    let error =
        RuntimeIdentityTable::from_json(&serde_json::to_string(&[row]).unwrap()).unwrap_err();
    assert!(error.message.contains("os"), "{}", error.message);
}

#[test]
fn grok_empty_hash_is_refused() {
    // LIVE-GROK 12-25 G-1: the reviewed Grok 2.0.21 hash is recorded;
    // an empty Grok hash no longer parses.
    let row = serde_json::json!([{ "runtime_id": "xai.grok", "runtime_version": "2.0.21", "os": "linux", "arch": "x86_64", "binary_hash": "" }]);
    let error = RuntimeIdentityTable::from_json(&row.to_string()).unwrap_err();
    assert!(error.message.contains("binary_hash"), "{}", error.message);
}

#[test]
fn every_offered_runtime_has_a_version_and_a_hash() {
    // LIVE-GROK 12-25 G-1 CLASS: over every runtime row, a version and
    // a hash are present; an empty hash is allowed only for a runtime
    // this release cannot launch (setup does not offer it).
    for entry in production_table().entries() {
        assert!(
            !entry.runtime_version.is_empty(),
            "{} has no version",
            entry.runtime_id
        );
        if entry.binary_hash.is_empty() {
            assert!(
                !wefton_contracts::runtime_list::aliases::launch_supported(
                    &entry.runtime_id,
                    &entry.os
                ),
                "{} is offered but has an empty hash",
                entry.runtime_id
            );
        }
    }
    // The parser holds the same line for new rows: offered runtimes
    // refuse an empty hash (pi.pi is offered too, with its recorded
    // hash); unoffered ones (cursor.cursor, retired) still parse.
    for offered in [
        serde_json::json!([{ "runtime_id": "xai.grok", "runtime_version": "2.0.21", "os": "linux", "arch": "x86_64", "binary_hash": "" }]),
        serde_json::json!([{ "runtime_id": "pi.pi", "runtime_version": "1.10.0", "os": "linux", "arch": "x86_64", "binary_hash": "" }]),
    ] {
        assert!(
            RuntimeIdentityTable::from_json(&offered.to_string()).is_err(),
            "offered runtime with empty hash parses: {offered}"
        );
    }
    let unoffered = serde_json::json!([{ "runtime_id": "cursor.cursor", "runtime_version": "1.0.0", "os": "linux", "arch": "x86_64", "binary_hash": "" }]);
    assert!(
        RuntimeIdentityTable::from_json(&unoffered.to_string())
            .unwrap()
            .lookup("cursor.cursor")
            .unwrap()
            .binary_hash
            .is_empty()
    );
}

#[test]
fn production_versions_have_one_source() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../../data/reviewed_runtimes.json")).unwrap();
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("runtime_version").is_some())
    );
    let table = production_table();
    assert!(table.lookup("pi.pi").is_some());
}

#[test]
fn release_versions_match_floor_and_fixed_archive_candidates() {
    let releases: serde_json::Value = serde_json::from_str(include_str!(
        "../../../artifacts/data/reviewed_releases.json"
    ))
    .unwrap();
    let floor: serde_json::Value = serde_json::from_str(include_str!(
        "../../../contracts/assets/runtime-list-floor.json"
    ))
    .unwrap();
    let follower_floor: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tools/runtime-list/floor.json")).unwrap();
    assert_eq!(floor, follower_floor, "signed floor copies differ");
    for cli in floor["clis"].as_array().unwrap() {
        let id = cli["runtime_id"].as_str().unwrap();
        let release = releases
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["runtime_id"] == id)
            .unwrap();
        assert!(
            cli["versions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["version"] == release["version"]),
            "{id} floor lacks reviewed version"
        );
    }
    let clis: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tools/runtime-list/clis.json")).unwrap();
    for cli in clis["clis"].as_array().unwrap() {
        if let Some(version) = cli.get("archive_version") {
            let id = cli["runtime_id"].as_str().unwrap();
            let release = releases
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["runtime_id"] == id)
                .unwrap();
            assert_eq!(version, &release["version"], "{id} fixed archive version");
        }
        if let Some(version) = cli.get("binary_version") {
            let id = cli["runtime_id"].as_str().unwrap();
            let release = releases
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["runtime_id"] == id)
                .unwrap();
            assert_eq!(version, &release["version"], "{id} fixed binary version");
        }
    }
}

#[test]
fn codex_identity_version_is_not_a_separate_pin() {
    let source = include_str!("../../src/session_rpc.rs");
    let identity = source
        .split("pub fn reviewed_codex_identity()")
        .nth(1)
        .unwrap()
        .split("pub(crate) struct ReviewedCodec")
        .next()
        .unwrap();
    assert!(
        !identity.contains("runtime_version: \""),
        "Codex identity must derive its version"
    );
}

#[test]
fn codex_identity_hash_is_not_a_separate_pin() {
    let source = include_str!("../../src/session_rpc.rs");
    let identity = source
        .split("pub fn reviewed_codex_identity()")
        .nth(1)
        .unwrap()
        .split("pub(crate) struct ReviewedCodec")
        .next()
        .unwrap();
    assert!(
        !identity.contains("binary_hash: \""),
        "Codex identity must derive version and hash together"
    );
}

#[test]
fn identity_version_mismatch_refuses_old_hash() {
    let identities = r#"[{"runtime_id":"meta.muse","runtime_version":"1.0.0","os":"linux","arch":"x86_64","binary_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]"#;
    let releases = r#"[{"runtime_id":"meta.muse","version":"2.0.0"}]"#;
    assert!(RuntimeIdentityTable::from_reviewed_json(identities, releases).is_err());
}

#[test]
fn first_release_identity_and_release_inventory_match() {
    use std::collections::BTreeSet;
    let required = BTreeSet::from([
        "openai.codex",
        "meta.muse",
        "github.copilot",
        "google.agy",
        "xai.grok",
        "pi.pi",
    ]);
    let releases: serde_json::Value = serde_json::from_str(include_str!(
        "../../../artifacts/data/reviewed_releases.json"
    ))
    .unwrap();
    let rows = releases.as_array().unwrap();
    let ids: BTreeSet<_> = rows
        .iter()
        .map(|row| row["runtime_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), rows.len(), "duplicate release runtime");
    assert_eq!(
        ids, required,
        "reviewed releases must cover exactly the first-release runtimes"
    );
    let table = production_table();
    let identity_ids: BTreeSet<_> = table.ids().collect();
    assert_eq!(
        identity_ids, required,
        "reviewed identities must cover exactly the first-release runtimes"
    );
    for row in table.entries() {
        let release = rows
            .iter()
            .find(|candidate| candidate["runtime_id"] == row.runtime_id)
            .unwrap();
        assert_eq!(
            release["version"].as_str(),
            Some(row.runtime_version.as_str()),
            "identity drift: {}",
            row.runtime_id
        );
    }
}
