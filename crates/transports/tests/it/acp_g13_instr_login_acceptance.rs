//! ACCEPTANCE:
use wefton_transports::acp_manifest::{
    ManifestSource, Tier, parse_manifest, protected_instruction_files,
};

#[test]
fn manifest_instruction_files_parsed() {
    let text = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":{"project_files":["EXAMPLE.md"],"space_file":null},"capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
    let m = parse_manifest(text, ManifestSource::DataDir).unwrap();
    assert_eq!(m.instructions_files, vec!["EXAMPLE.md".to_string()]);
    assert_eq!(m.instructions_space_file, None);
    // Community protects the union of all known instruction files.
    let all = protected_instruction_files(std::slice::from_ref(&m), Tier::Community);
    assert!(all.contains(&"EXAMPLE.md".to_string()));
    let own = protected_instruction_files(std::slice::from_ref(&m), Tier::Verified);
    assert_eq!(own, vec!["EXAMPLE.md".to_string()]);
}

#[test]
fn l1_space_file_signal_rule() {
    use wefton_transports::acp_manifest::{embedded_manifests, l1_space_file_unsupported};
    // Legacy string-form embedded manifests (Codex) keep current behavior.
    let codex = embedded_manifests()
        .into_iter()
        .find(|m| m.id == "openai.codex")
        .unwrap();
    assert!(!l1_space_file_unsupported(&codex));
    // A manifest with a null space file and declared project
    // files must raise the L1 signal rule (removing it turns this red).
    let text = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":{"project_files":["EXAMPLE.md"],"space_file":null},"capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
    let m = parse_manifest(text, ManifestSource::DataDir).unwrap();
    assert!(l1_space_file_unsupported(&m));
    assert!(wefton_contracts::acp_manifest_facts::acp_manifest_exists(
        "github.copilot"
    ));
}

#[test]
fn l1_null_space_file_with_empty_project_files() {
    use wefton_transports::acp_manifest::l1_space_file_unsupported;
    // Null space_file must signal even when project_files is empty.
    let text = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":{"project_files":[],"space_file":null},"capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
    let m = parse_manifest(text, ManifestSource::DataDir).unwrap();
    assert!(l1_space_file_unsupported(&m));
    // Verified tier: null space file alone must signal, even with no files.
    let mut verified = wefton_transports::acp_manifest::embedded_manifests()
        .into_iter()
        .find(|m| m.id == "github.copilot")
        .unwrap();
    verified.instructions_space_file = None;
    verified.instructions_files = Vec::new();
    verified.instructions = String::new();
    assert!(l1_space_file_unsupported(&verified));
}

#[test]
fn login_check_kinds() {
    use wefton_transports::acp_manifest::{LoginCheckKind, login_check_outcome};
    assert_eq!(
        login_check_outcome(LoginCheckKind::FileExists, Some(true), None, None),
        "logged_in"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::FileExists, Some(false), None, None),
        "not_logged_in"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::EnvPresent, None, Some(true), None),
        "logged_in"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::EnvPresent, None, Some(false), None),
        "not_logged_in"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::AcpAuth, None, None, Some(true)),
        "logged_in"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::AcpAuth, None, None, Some(false)),
        "not_logged_in"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::AcpAuth, None, None, None),
        "unknown"
    );
    assert_eq!(
        login_check_outcome(LoginCheckKind::Command, None, None, None),
        "unknown"
    );
}
