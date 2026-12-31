//! ACCEPTANCE:
use wefton_transports::acp_manifest::{CommunityAddInputs, community_add_check};

struct RemoveOnDrop(std::path::PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn inputs() -> CommunityAddInputs {
    CommunityAddInputs {
        manifest_text: r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#.into(),
        accept_unverified: true,
        pin_matches: true,
        signed_ids: vec!["github.copilot".into()],
        signed_hashes: vec!["abc123".into()],
        executable_sha256: "def456".into(),
        excluded_agent_names: vec!["claude-code-acp".into()],
    actual_executable_name: String::new(),
    }
}
#[test]
fn add_checks_order_and_reasons() {
    assert!(community_add_check(&inputs()).is_ok());
    let mut i = inputs();
    i.accept_unverified = false;
    assert_eq!(
        community_add_check(&i).unwrap_err().reason,
        "community_accept_required"
    );
    let mut i = inputs();
    i.pin_matches = false;
    assert_eq!(
        community_add_check(&i).unwrap_err().reason,
        "community_pin_mismatch"
    );
    let mut i = inputs();
    i.executable_sha256 = "abc123".into();
    assert_eq!(
        community_add_check(&i).unwrap_err().reason,
        "community_reserved_runtime"
    );
}

#[test]
fn add_remove_transaction_files() {
    use wefton_contracts::runtime_list::community::CommunityAdmissionRecord;
    use wefton_transports::acp_manifest::{
        community_add_to_data_dir, community_remove_from_data_dir,
    };
    let dir_path = std::env::temp_dir().join(format!("wefton-add-remove-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir_path);
    std::fs::create_dir_all(&dir_path).unwrap();
    let _cleanup = RemoveOnDrop(dir_path.clone());
    let dir = &dir_path;
    let record = CommunityAdmissionRecord {
        models: vec![],
        runtime_id: "unverified.demo".into(),
        manifest_sha256: "a".repeat(64),
        executable_sha256: "b".repeat(64),
        pinned_files: vec![],
        os: "linux".into(),
        arch: "x86_64".into(),
        data_dir_identity: "d1".into(),
        machine_id: "mach1".into(),
        agent_name: "demo-acp".into(),
        binary_path: "/bin/fake-acp".into(),
        protocol_version: 1,
        version: "0.1.0".into(),
        actor: "human:tester".into(),
        accepted_warning:
            "This runtime is community / unverified; its output has not been verified.".into(),
        admitted_at: "2026-12-19T00:00:00Z".into(),
    };
    let manifest_path = community_add_to_data_dir(dir, &inputs().manifest_text, &record).unwrap();
    assert!(manifest_path.exists());
    let admissions = dir.join("community-admissions.json");
    assert!(admissions.exists());
    let text = std::fs::read_to_string(&admissions).unwrap();
    assert!(text.contains("unverified.demo"));
    community_remove_from_data_dir(dir, "unverified.demo").unwrap();
    assert!(!manifest_path.exists());
    let text = std::fs::read_to_string(&admissions).unwrap();
    assert!(!text.contains("unverified.demo"));
}

#[test]
fn failed_repeat_add_preserves_prior_installation() {
    use wefton_contracts::runtime_list::community::CommunityAdmissionRecord;
    use wefton_transports::acp_manifest::{
        community_add_to_data_dir, community_remove_from_data_dir,
    };
    let dir_path =
        std::env::temp_dir().join(format!("wefton-repeat-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir_path);
    std::fs::create_dir_all(&dir_path).unwrap();
    let _cleanup = RemoveOnDrop(dir_path.clone());
    let record = CommunityAdmissionRecord {
        models: vec![],
        runtime_id: "unverified.demo".into(),
        manifest_sha256: "a".repeat(64),
        executable_sha256: "b".repeat(64),
        pinned_files: vec![],
        os: "linux".into(),
        arch: "x86_64".into(),
        data_dir_identity: "d1".into(),
        machine_id: "mach1".into(),
        agent_name: "demo-acp".into(),
        binary_path: "/bin/fake-acp".into(),
        protocol_version: 1,
        version: "0.1.0".into(),
        actor: "human:tester".into(),
        accepted_warning:
            "This runtime is community / unverified; its output has not been verified.".into(),
        admitted_at: "2026-12-19T00:00:00Z".into(),
    };
    let manifest_path =
        community_add_to_data_dir(&dir_path, &inputs().manifest_text, &record).unwrap();
    let before_manifest = std::fs::read(&manifest_path).unwrap();
    let before_admissions = std::fs::read(dir_path.join("community-admissions.json")).unwrap();
    // Refuse the transaction when its journal cannot be staged.
    let tmp = dir_path.join(".community-undo.json");
    std::fs::create_dir_all(&tmp).unwrap();
    assert!(community_add_to_data_dir(&dir_path, &inputs().manifest_text, &record).is_err());
    assert_eq!(std::fs::read(&manifest_path).unwrap(), before_manifest);
    assert_eq!(
        std::fs::read(dir_path.join("community-admissions.json")).unwrap(),
        before_admissions
    );
    let _ = std::fs::remove_dir_all(&tmp);
    // Remove must also preserve state byte-for-byte when its write fails.
    std::fs::create_dir_all(&tmp).unwrap();
    assert!(community_remove_from_data_dir(&dir_path, "unverified.demo").is_err());
    assert_eq!(std::fs::read(&manifest_path).unwrap(), before_manifest);
    assert_eq!(
        std::fs::read(dir_path.join("community-admissions.json")).unwrap(),
        before_admissions
    );
    let _ = std::fs::remove_dir_all(&dir_path);
}

#[test]
fn probe_capability_check() {
    use wefton_transports::acp_manifest::{ManifestSource, community_probe_check, parse_manifest};
    let m = parse_manifest(&inputs().manifest_text, ManifestSource::DataDir).unwrap();
    assert!(community_probe_check(&m, "demo-acp", 1, false, &[]).is_ok());
    // Declared resume=false but CLI reports loadSession=true is consistent;
    // wrong agent name is reserved/mismatch territory.
    assert_eq!(
        community_probe_check(&m, "copilot", 1, false, &["copilot".to_string()])
            .unwrap_err()
            .reason,
        "community_reserved_runtime"
    );
    assert_eq!(
        community_probe_check(&m, "other-agent", 1, false, &[])
            .unwrap_err()
            .reason,
        "community_capability_mismatch"
    );
}
