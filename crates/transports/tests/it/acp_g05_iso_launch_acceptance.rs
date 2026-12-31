//! ACCEPTANCE:
use wefton_transports::acp_manifest::{
    ManifestSource, acp_launch_refusal, launch_for, launch_record_json, parse_manifest,
};

fn manifest(mode: &str) -> wefton_transports::acp_manifest::AcpManifest {
    let text = format!(
        r#"{{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{{"command":"demo-acp","args":["--acp"],"env":{{"DEMO_HOME":"{{login_dir}}"}},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"}},"acp_protocol_versions":[1],"protocol_id":null}},"login":{{"linux":{{"mode":"{mode}","dir":"~/.demo","env":{{}}}},"windows":{{"mode":"in_place","dir":"~/.demo","env":{{}}}},"check":{{"command":"demo","args":["status"]}},"hint":"Run demo login."}},"session":{{"second_prompt":"queue","steer":"none","resume":"none"}},"models":{{"kind":"none","key":null}},"effort":{{"apply":{{"kind":"none","key":null}},"levels":[]}},"usage":{{"turn":[],"quota":[]}},"isolation":{{"mode":"inherited","extra_write":["{{state_dir}}/cache"],"network":{{"kind":"default"}},"nested_sandbox":"kept"}},"instructions":"demo","capabilities":{{"mcp":"none","resume":false}},"limits":{{"allow_network":false,"allow_host_exec":false}},"terms":null,"verified":null}}"#
    );
    // community cannot use hands_on_host at parse time; use verified embedded-style source for that case via DataDir parse expectation handled by caller
    parse_manifest(&text, ManifestSource::DataDir).unwrap()
}
#[test]
fn record_shape_from_manifest() {
    let m = manifest("in_place");
    let r = launch_record_json(&m, &launch_for(&m, &Default::default()).unwrap());
    assert_eq!(r["mode"], "acp");
    assert_eq!(
        r["capabilities"],
        serde_json::json!(["send_turn", "stream_events"])
    );
    assert_eq!(r["argv_template"], serde_json::json!(["--acp"]));
    assert_eq!(r["sign_in"]["destination"], "/auth");
    assert_eq!(r["env_fixes"]["DEMO_HOME"], "/auth");
    assert_eq!(
        r["extra_write_roots"],
        serde_json::json!(["/var/lib/wefton-state/cache"])
    );
    assert_eq!(r["nested_sandbox"], "kept");
    assert_eq!(r["wrapper_choice"], "direct");
    assert_eq!(r["prompt_input_route"], "acp-session");
    assert_eq!(acp_launch_refusal(&m), None);
}
#[test]
fn hands_on_host_refusal_reason() {
    // A verified manifest whose current-OS login mode is
    // hands_on_host must be refused by the production launch helper with
    // the stable reason (removing the refusal branch turns this red).
    let mut m = wefton_transports::acp_manifest::embedded_manifests()
        .into_iter()
        .find(|m| m.id == "github.copilot")
        .unwrap();
    if cfg!(target_os = "windows") {
        m.login.windows = "hands_on_host".into();
    } else {
        m.login.linux = "hands_on_host".into();
    }
    assert_eq!(
        acp_launch_refusal(&m),
        Some("acp_login_mode_outside_isolation")
    );
    // And the generated record carries every native-catalog field.
    let r = launch_record_json(&m, &launch_for(&m, &Default::default()).unwrap());
    for field in [
        "executable_template",
        "cwd_alias",
        "state_dir_ref",
        "sign_in_access",
        "extra_read_roots",
        "enumerate_paths",
    ] {
        assert!(r.get(field).is_some(), "missing {field}: {r}");
    }
}

#[test]
fn login_relative_from_manifest() {
    use wefton_transports::acp_manifest::login_relative_dir;
    let m = manifest("in_place");
    assert_eq!(login_relative_dir(&m).as_deref(), Some(".demo"));
    let embedded = wefton_transports::acp_manifest::embedded_manifests();
    let copilot = embedded.iter().find(|m| m.id == "github.copilot").unwrap();
    assert_eq!(login_relative_dir(copilot).as_deref(), Some(".copilot"));
    assert_eq!(
        copilot.login.linux_env["COPILOT_HOME"],
        "{state_dir}/.copilot"
    );
}
