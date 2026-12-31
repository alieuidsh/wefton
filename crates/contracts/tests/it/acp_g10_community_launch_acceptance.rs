//! ACCEPTANCE:
use wefton_contracts::runtime_list::community::{
    CommunityAdmissionRecord, CommunityLaunchCurrent, resolve_community_launch,
};

fn record() -> CommunityAdmissionRecord {
    CommunityAdmissionRecord {
        models: vec![],
        runtime_id: "unverified.demo".into(),
        manifest_sha256: "a".repeat(64),
        executable_sha256: "b".repeat(64),
        pinned_files: vec![("a.txt".into(), "c".repeat(64))],
        os: "linux".into(),
        arch: "x86_64".into(),
        data_dir_identity: "d1".into(),
        machine_id: "mach1".into(),
        agent_name: "demo-acp".into(),
        binary_path: "/bin/fake-acp".into(),
        protocol_version: 1,
        version: "1.2.3".into(),
        actor: "human:tester".into(),
        accepted_warning:
            "This runtime is community / unverified; its output has not been verified.".into(),
        admitted_at: "2026-12-19T00:00:00Z".into(),
    }
}
fn current() -> CommunityLaunchCurrent {
    CommunityLaunchCurrent {
        runtime_id: "unverified.demo".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        data_dir_identity: "d1".into(),
        machine_id: "mach1".into(),
        executable_sha256: "b".repeat(64),
        pinned_files: vec![("a.txt".into(), "c".repeat(64))],
        manifest_sha256: "a".repeat(64),
        denied: false,
        now_verified: false,
    }
}
#[test]
fn community_launch_checks() {
    let ok = resolve_community_launch(&record(), &current()).unwrap();
    assert_eq!(ok.admission, "community");
    let mut c = current();
    c.data_dir_identity = "other".into();
    assert_eq!(
        resolve_community_launch(&record(), &c).unwrap_err().reason,
        "selected_launch_unverified"
    );
    let mut c = current();
    c.executable_sha256 = "changed".into();
    assert_eq!(
        resolve_community_launch(&record(), &c).unwrap_err().reason,
        "runtime_binary_changed"
    );
    let mut c = current();
    c.manifest_sha256 = "changed".into();
    assert_eq!(
        resolve_community_launch(&record(), &c).unwrap_err().reason,
        "community_manifest_changed"
    );
    let mut c = current();
    c.denied = true;
    assert_eq!(
        resolve_community_launch(&record(), &c).unwrap_err().reason,
        "runtime_version_revoked"
    );
    let mut c = current();
    c.now_verified = true;
    assert_eq!(
        resolve_community_launch(&record(), &c).unwrap_err().reason,
        "community_now_verified"
    );
}

#[test]
fn admissions_parse_object_pins_and_rejects_malformed() {
    use wefton_contracts::runtime_list::community::parse_community_admissions;
    // On-disk pinned_files use {relpath, sha256} objects.
    let doc = serde_json::json!([{
        "runtime_id": "unverified.demo", "manifest_sha256": "a".repeat(64),
        "executable_sha256": "b".repeat(64),
        "pinned_files": [{"relpath": "a.txt", "sha256": "c".repeat(64)}],
        "os": "linux", "arch": "x86_64", "data_dir_identity": "d1",
        "machine_id": "mach1", "agent_name": "demo-acp", "binary_path": "/bin/fake-acp", "protocol_version": 1,
        "version": "1.2.3", "actor": "human:tester",
        "accepted_warning": "This runtime is community / unverified; its output has not been verified.", "admitted_at": "2026-12-19T00:00:00Z"
    }]);
    let parsed = parse_community_admissions(doc.to_string().as_bytes()).unwrap();
    assert_eq!(
        parsed[0].pinned_files,
        vec![("a.txt".to_string(), "c".repeat(64))]
    );
    assert_eq!(parsed[0].version, "1.2.3");
    assert_eq!(parsed[0].actor, "human:tester");
    // Malformed records must be refused, never silently emptied.
    for bad in [
        serde_json::json!([null]),
        serde_json::json!([{}]),
        serde_json::json!([{"runtime_id": "unverified.demo", "pinned_files": [null]}]),
        serde_json::json!([{"runtime_id": "unverified.demo", "pinned_files": [{"relpath": "a.txt"}]}]),
    ] {
        assert!(
            parse_community_admissions(bad.to_string().as_bytes()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn incomplete_admission_evidence_refused() {
    use wefton_contracts::runtime_list::community::parse_community_admissions;
    // Each evidence field is required and validated independently.
    for (key, bad) in [
        ("version", serde_json::json!("")),
        ("actor", serde_json::json!("tester")),
        ("accepted_warning", serde_json::json!("warn")),
        ("admitted_at", serde_json::json!("")),
        ("manifest_sha256", serde_json::json!("m1")),
        ("executable_sha256", serde_json::json!("e1")),
    ] {
        let mut doc = serde_json::json!([{
            "runtime_id": "unverified.demo",
            "manifest_sha256": "a".repeat(64),
            "executable_sha256": "b".repeat(64),
            "pinned_files": [{"relpath": "a.txt", "sha256": "c".repeat(64)}],
            "os": "linux", "arch": "x86_64", "data_dir_identity": "d1",
            "machine_id": "mach1", "agent_name": "demo-acp", "binary_path": "/bin/fake-acp", "protocol_version": 1,
            "version": "1.2.3", "actor": "human:tester",
            "accepted_warning": "This runtime is community / unverified; its output has not been verified.",
            "admitted_at": "2026-12-19T00:00:00Z"
        }]);
        doc[0][key] = bad;
        assert!(
            parse_community_admissions(doc.to_string().as_bytes()).is_err(),
            "key {key} must refuse"
        );
    }
    // Bad pin path (traversal / absolute) refuses.
    let doc = serde_json::json!([{
        "runtime_id": "unverified.demo",
        "manifest_sha256": "a".repeat(64),
        "executable_sha256": "b".repeat(64),
        "pinned_files": [{"relpath": "../escape", "sha256": "c".repeat(64)}],
        "os": "linux", "arch": "x86_64", "data_dir_identity": "d1",
        "machine_id": "mach1", "agent_name": "demo-acp", "binary_path": "/bin/fake-acp", "protocol_version": 1,
        "version": "1.2.3", "actor": "human:tester",
        "accepted_warning": "This runtime is community / unverified; its output has not been verified.",
        "admitted_at": "2026-12-19T00:00:00Z"
    }]);
    assert!(parse_community_admissions(doc.to_string().as_bytes()).is_err());
    // A record built in code with empty evidence must not launch.
    let mut r = record();
    r.version = String::new();
    assert!(resolve_community_launch(&r, &current()).is_err());
}

#[test]
fn admissions_render_parse_roundtrip() {
    use wefton_contracts::runtime_list::community::{
        parse_community_admissions, render_community_admissions,
    };
    let bytes = render_community_admissions(&[record()]);
    assert_eq!(parse_community_admissions(&bytes).unwrap(), vec![record()]);
}

#[test]
fn malformed_evidence_fields_refused() {
    use wefton_contracts::runtime_list::community::parse_community_admissions;
    // Reject a blank human, blank version, bogus time and a signed id
    // each refuse at parse (and therefore at launch), separately.
    for (key, bad) in [
        ("actor", serde_json::json!("human: ")),
        ("actor", serde_json::json!("human:")),
        ("version", serde_json::json!(" ")),
        ("admitted_at", serde_json::json!("bogus")),
        ("runtime_id", serde_json::json!("github.copilot")),
        ("binary_path", serde_json::json!("relative/fake-acp")),
    ] {
        let mut doc = serde_json::json!([{
            "runtime_id": "unverified.demo",
            "manifest_sha256": "a".repeat(64),
            "executable_sha256": "b".repeat(64),
            "pinned_files": [{"relpath": "a.txt", "sha256": "c".repeat(64)}],
            "os": "linux", "arch": "x86_64", "data_dir_identity": "d1",
            "machine_id": "mach1", "agent_name": "demo-acp", "binary_path": "/bin/fake-acp", "protocol_version": 1,
            "version": "1.2.3", "actor": "human:tester",
            "accepted_warning": "This runtime is community / unverified; its output has not been verified.",
            "admitted_at": "unix:1700000000"
        }]);
        doc[0][key] = bad;
        assert!(
            parse_community_admissions(doc.to_string().as_bytes()).is_err(),
            "key {key} must refuse"
        );
    }
}

#[test]
fn calendar_and_zone_checked_at_parse_and_launch() {
    use wefton_contracts::runtime_list::community::{
        parse_community_admissions, render_community_admissions,
    };
    for (time, valid) in [
        ("2026-99-99Tnonsense!!", false),
        ("2026-02-29T00:00:00Z", false),
        ("2024-02-29T00:00:00.125+08:00", true),
        ("2026-02-28T24:00:00Z", false),
        ("2026-02-28T00:00:00+00:60", false),
    ] {
        let mut r = record();
        r.admitted_at = time.into();
        assert_eq!(
            parse_community_admissions(&render_community_admissions(&[r.clone()])).is_ok(),
            valid,
            "{time}"
        );
        assert_eq!(resolve_community_launch(&r, &current()).is_ok(), valid);
    }
}
