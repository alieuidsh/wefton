//! ACCEPTANCE: the reviewed release table covers every public runtime on linux-x86_64 and windows-x86_64 with a row or an `unavailable` entry that names a reason and a vendor source, and every row stays inside its runtime's allowed hosts.

use base64::Engine as _;
use serde_json::{Value, json};

const TABLE: &str = include_str!("../../data/reviewed_releases.json");
const COVERAGE: &str = include_str!("../../data/reviewed_release_coverage.json");
const CLIS: &str = include_str!("../../../../tools/runtime-list/clis.json");

const PUBLIC_RUNTIMES: [&str; 6] = [
    "openai.codex",
    "meta.muse",
    "github.copilot",
    "xai.grok",
    "pi.pi",
    "google.agy",
];
const PLATFORMS: [(&str, &str); 2] = [("linux", "x86_64"), ("windows", "x86_64")];
const LEGACY_ROWS: [&str; 0] = [];

fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (!authority.is_empty() && !authority.contains(['@', ':', ' ', '\\'])).then_some(authority)
}

fn non_empty(v: &Value, key: &str) -> bool {
    v.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn coverage_of<'a>(coverage: &'a Value, id: &str) -> Option<&'a Value> {
    coverage["runtimes"]
        .as_array()?
        .iter()
        .find(|r| r["runtime_id"] == id)
}

fn table_artifact<'a>(table: &'a Value, id: &str, os: &str, arch: &str) -> Option<&'a Value> {
    table
        .as_array()?
        .iter()
        .find(|r| r["runtime_id"] == id)?
        .get("artifacts")?
        .as_array()?
        .iter()
        .find(|a| a["os"] == os && a["arch"] == arch)
}

fn coverage_problems(table: &Value, coverage: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    for id in PUBLIC_RUNTIMES {
        let Some(entry) = coverage_of(coverage, id) else {
            problems.push(format!("{id}: no coverage entry"));
            continue;
        };
        for (os, arch) in PLATFORMS {
            let key = format!("{os}-{arch}");
            let pair = format!("{id} {key}");
            let cell = &entry["platforms"][&key];
            let has_row = table_artifact(table, id, os, arch).is_some();
            match cell["status"].as_str() {
                Some("row") => {
                    if !has_row {
                        problems.push(format!("{pair}: coverage says row, table has none"));
                    }
                    if !non_empty(cell, "source") || !non_empty(cell, "proof") {
                        problems.push(format!("{pair}: row without source or proof"));
                    }
                }
                Some("unavailable") => {
                    if has_row {
                        problems.push(format!("{pair}: unavailable but the table has a row"));
                    }
                    if !non_empty(cell, "reason") || !non_empty(cell, "source") {
                        problems.push(format!("{pair}: unavailable without reason or source"));
                    }
                }
                _ => problems.push(format!("{pair}: neither row nor unavailable")),
            }
        }
    }
    problems
}

fn schema_problems(table: &Value, coverage: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(rows) = table.as_array() else {
        return vec!["table is not an array".into()];
    };
    for row in rows {
        let id = row["runtime_id"].as_str().unwrap_or("?");
        if LEGACY_ROWS.contains(&id) {
            continue;
        }
        let Some(entry) = coverage_of(coverage, id) else {
            problems.push(format!("{id}: table row without coverage entry"));
            continue;
        };
        let allowed: Vec<&str> = entry["allowed_hosts"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if allowed.is_empty() {
            problems.push(format!("{id}: no allowed_hosts"));
        }
        for a in row["artifacts"].as_array().into_iter().flatten() {
            let os = a["os"].as_str().unwrap_or("?");
            let pair = format!("{id} {os}");
            let url = a["url"].as_str().unwrap_or("");
            match host(url) {
                Some(h) if allowed.contains(&h) => {}
                Some(h) => problems.push(format!("{pair}: host {h} not in allowed hosts")),
                None => problems.push(format!("{pair}: url is not a plain https url")),
            }
            if a["max_bytes"].as_u64().is_none_or(|n| n == 0) {
                problems.push(format!("{pair}: max_bytes must be > 0"));
            }
            let digest = a["sri"]
                .as_str()
                .and_then(|s| s.strip_prefix("sha512-"))
                .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok());
            if digest.is_none_or(|d| d.len() != 64) {
                problems.push(format!("{pair}: sri is not a sha512 digest"));
            }
            let entry_path = a["entry"].as_str().unwrap_or("");
            if entry_path.is_empty()
                || entry_path.starts_with('/')
                || entry_path.contains(['\\', ':'])
                || entry_path
                    .split('/')
                    .any(|p| p.is_empty() || p == "." || p == "..")
            {
                problems.push(format!("{pair}: entry must be a relative path"));
            }
            if a["windows"].as_bool() != Some(os == "windows") {
                problems.push(format!("{pair}: windows flag does not match os"));
            }
        }
    }
    problems
}

fn clis_problems(clis: &Value, coverage: &Value) -> Vec<String> {
    let floor = wefton_contracts::runtime_list::production_floor().expect("reviewed runtime floor");
    let mut problems = Vec::new();
    for id in PUBLIC_RUNTIMES {
        let Some(entry) = coverage_of(coverage, id) else {
            problems.push(format!("{id}: no coverage entry"));
            continue;
        };
        let kind = entry["list_evidence_kind"].as_str().unwrap_or("");
        let signed = floor.block(id).expect("public runtime in the floor");
        if signed.vendor_evidence_kind.as_str() != kind {
            problems.push(format!(
                "{id}: list_evidence_kind {kind:?} differs from the floor"
            ));
        }
        if !non_empty(entry, "vendor_evidence") {
            problems.push(format!("{id}: vendor_evidence missing"));
        }
        if kind == "none" {
            continue;
        }
        let Some(block) = clis["clis"]
            .as_array()
            .and_then(|b| b.iter().find(|b| b["runtime_id"] == id))
        else {
            problems.push(format!("{id}: no clis.json block"));
            continue;
        };
        if block["vendor_evidence_kind"] != kind {
            problems.push(format!("{id}: clis.json evidence kind differs"));
        }
        for (os, arch) in PLATFORMS {
            let covered = entry["platforms"][&format!("{os}-{arch}")]["status"] == "row";
            let listed = block["platforms"]
                .as_array()
                .is_some_and(|p| p.iter().any(|p| p["os"] == os && p["arch"] == arch));
            // A reviewed native download can exist without a signed list
            // row (for example the Windows build of pi).
            let required = !signed.known_versions(os, arch).is_empty();
            if required && !covered {
                problems.push(format!("{id} {os}: floor without a reviewed row"));
            }
            if required && !listed {
                problems.push(format!("{id} {os}: row without a clis.json platform"));
            }
        }
    }
    problems
}

fn load(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn every_public_runtime_has_a_row_or_a_reasoned_unavailable_on_both_platforms() {
    let problems = coverage_problems(&load(TABLE), &load(COVERAGE));
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn coverage_is_red_for_a_missing_pair_or_an_unreasoned_unavailable() {
    let coverage = load(COVERAGE);
    let mut base = load(TABLE);
    for row in base.as_array_mut().unwrap() {
        row["artifacts"]
            .as_array_mut()
            .unwrap()
            .retain(|a| a["os"] == "linux");
    }
    base.as_array_mut()
        .unwrap()
        .retain(|r| r["runtime_id"] != "pi.pi" && r["runtime_id"] != "google.agy");
    let problems = coverage_problems(&base, &coverage);
    for pair in [
        "github.copilot windows-x86_64",
        "xai.grok windows-x86_64",
        "meta.muse windows-x86_64",
        "pi.pi linux-x86_64",
        "google.agy linux-x86_64",
    ] {
        assert!(
            problems.iter().any(|p| p.starts_with(pair)),
            "{pair} must be reported: {problems:#?}"
        );
    }
    let mut broken = coverage.clone();
    let cell = broken["runtimes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["runtime_id"] == "pi.pi")
        .unwrap()["platforms"]["windows-x86_64"]
        .as_object_mut()
        .unwrap();
    cell.insert("status".into(), json!("unavailable"));
    cell.insert("reason".into(), json!("  "));
    cell.remove("proof");
    let problems = coverage_problems(&load(TABLE), &broken);
    assert!(
        problems
            .iter()
            .any(|p| p == "pi.pi windows-x86_64: unavailable without reason or source"),
        "{problems:#?}"
    );
    let mut broken = coverage;
    broken["runtimes"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r["runtime_id"] != "google.agy");
    assert!(
        coverage_problems(&load(TABLE), &broken)
            .iter()
            .any(|p| p == "google.agy: no coverage entry")
    );
}

#[test]
fn table_rows_are_inside_allowed_hosts_with_sha512_and_relative_entries() {
    let problems = schema_problems(&load(TABLE), &load(COVERAGE));
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn schema_is_red_for_each_broken_field_in_a_scratch_copy() {
    let coverage = load(COVERAGE);
    let breaks: [(&str, Value, &str); 6] = [
        (
            "url",
            json!("https://evil.example/x"),
            "host evil.example not in allowed hosts",
        ),
        ("max_bytes", json!(0), "max_bytes must be > 0"),
        (
            "sri",
            json!("sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            "sri is not a sha512 digest",
        ),
        ("entry", json!("../escape"), "entry must be a relative path"),
        ("entry", json!("/abs/bin"), "entry must be a relative path"),
        ("windows", json!(true), "windows flag does not match os"),
    ];
    for (field, value, expected) in breaks {
        let mut table = load(TABLE);
        let copilot = table
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["runtime_id"] == "github.copilot")
            .unwrap();
        copilot["artifacts"][0][field] = value;
        let problems = schema_problems(&table, &coverage);
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("github.copilot linux") && p.ends_with(expected)),
            "{field}: {problems:#?}"
        );
    }
    let mut table = load(TABLE);
    table[0]["runtime_id"] = json!("unlisted.runtime");
    assert!(
        schema_problems(&table, &coverage)
            .iter()
            .any(|p| p == "unlisted.runtime: table row without coverage entry")
    );
}

#[test]
fn signing_inputs_carry_every_runtime_whose_list_evidence_is_not_none() {
    let problems = clis_problems(&load(CLIS), &load(COVERAGE));
    assert!(problems.is_empty(), "{problems:#?}");
    let mut clis = load(CLIS);
    clis["clis"]
        .as_array_mut()
        .unwrap()
        .retain(|b| b["runtime_id"] != "github.copilot");
    assert!(
        clis_problems(&clis, &load(COVERAGE))
            .iter()
            .any(|p| p == "github.copilot: no clis.json block")
    );
    let mut clis = load(CLIS);
    let muse = clis["clis"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|b| b["runtime_id"] == "meta.muse")
        .unwrap();
    muse["platforms"].as_array_mut().unwrap().remove(0);
    assert!(
        clis_problems(&clis, &load(COVERAGE))
            .iter()
            .any(|p| p == "meta.muse linux: row without a clis.json platform")
    );
}

#[test]
fn native_release_table_promotes_agy_and_pi_windows_to_rows() {
    let table = load(TABLE);
    let coverage = load(COVERAGE);
    for (id, kind, entry) in [
        ("pi.pi", "zip", "pi.exe"),
        ("google.agy", "https_binary", "agy.exe"),
    ] {
        let cell =
            &coverage_of(&coverage, id).expect("coverage entry")["platforms"]["windows-x86_64"];
        assert_eq!(cell["status"].as_str(), Some("row"), "{id}");
        assert!(non_empty(cell, "source"), "{id}");
        assert!(non_empty(cell, "proof"), "{id}");
        let artifact =
            table_artifact(&table, id, "windows", "x86_64").expect("windows table artifact");
        assert_eq!(artifact["entry"].as_str(), Some(entry), "{id}");
        assert_eq!(artifact["kind"].as_str(), Some(kind), "{id}");
    }
    for id in PUBLIC_RUNTIMES {
        for (os, arch) in PLATFORMS {
            let key = format!("{os}-{arch}");
            let status =
                coverage_of(&coverage, id).expect("coverage entry")["platforms"][&key]["status"]
                    .as_str();
            assert_eq!(status, Some("row"), "{id} {key}");
        }
    }
}

#[test]
fn rows_that_need_a_product_rule_name_it_and_unavailable_candidates_are_complete() {
    let coverage = load(COVERAGE);
    for runtime in coverage["runtimes"].as_array().unwrap() {
        for cell in runtime["platforms"].as_object().unwrap().values() {
            if let Some(needs) = cell.get("needs_rule") {
                assert!(
                    needs
                        .as_array()
                        .is_some_and(|n| !n.is_empty() && n.iter().all(Value::is_string)),
                    "{runtime:?}"
                );
            }
            if let Some(candidate) = cell.get("candidate") {
                for key in ["version", "url", "sri", "entry"] {
                    assert!(non_empty(candidate, key), "candidate lacks {key}");
                }
                assert!(candidate["bytes"].as_u64().is_some_and(|n| n > 0));
                assert!(host(candidate["url"].as_str().unwrap()).is_some());
            }
        }
        let redirects = runtime.get("redirect_hosts").is_some();
        let needs_redirect = runtime["platforms"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c.to_string().contains("follow_redirect_to_"));
        assert_eq!(redirects, needs_redirect, "{}", runtime["runtime_id"]);
    }
}
