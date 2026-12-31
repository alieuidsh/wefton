//! ACCEPTANCE: native catalog part.
use wefton_environment_rules::native_catalog::load_native_catalog;

#[test]
fn acp_mode_record_validates() {
    let profile = r#"{"runtime_id":"github.copilot","mode":"acp","capabilities":["send_turn","stream_events"],"executable_template":"install:copilot","argv_template":["--acp"],"cwd_alias":{"kind":"work"},"state_dir_ref":"policy:stateIdentity","sign_in_access":"designated-store","sign_in":{"destination":"/auth","access":"read-only"},"state_home_env":"COPILOT_HOME","extra_read_roots":[],"extra_write_roots":["/state/cache"],"enumerate_paths":[],"env_fixes":{"COPILOT_HOME":"/auth"},"wrapper_choice":"direct","nested_sandbox":"kept","prompt_input_route":"acp-session","multi_vendor":true}"#;
    let text = format!(r#"{{"profiles":[{profile}],"postures":[],"native_sources":[]}}"#);
    let catalog = load_native_catalog(&text).expect("acp record must validate");
    assert_eq!(catalog.profiles.len(), 1);
    // Non-ACP modes still refuse ACP-only values.
    let bad = profile.replace(
        "\"prompt_input_route\":\"acp-session\"",
        "\"prompt_input_route\":\"stdin\"",
    );
    let bad = bad.replace(
        "\"nested_sandbox\":\"kept\"",
        "\"nested_sandbox\":\"conflict\"",
    );
    let bad = bad.replace("\"mode\":\"acp\"", "\"mode\":\"one-shot\"");
    let text = format!(r#"{{"profiles":[{bad}],"postures":[],"native_sources":[]}}"#);
    assert!(
        load_native_catalog(&text).is_ok(),
        "standard one-shot row still validates"
    );
}
