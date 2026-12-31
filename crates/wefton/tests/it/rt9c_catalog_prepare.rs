//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use std::collections::BTreeMap;
use std::path::PathBuf;
use wefton_environment_rules::native_catalog::load_native_catalog;
use wefton_execution_ports::linux_launch_inputs::{
    LinuxMountAccess, LinuxProfileValues, LinuxSignInSpec,
};
use wefton_isolation_backends::launch_prepare::{PreparedMountAccess, prepare_launch};

const GOOD_PROFILE: &str = r#"{"runtime_id":"plugin-a.runtime-a","mode":"a","executable_template":"install:a","argv_template":["run"],"cwd_alias":{"kind":"work"},"state_dir_ref":"policy:stateIdentity","sign_in_access":"none","extra_read_roots":[],"extra_write_roots":[],"enumerate_paths":[],"env_fixes":{},"wrapper_choice":"direct","nested_sandbox":"disabled-for-run","prompt_input_route":"stdin","multi_vendor":false}"#;

fn catalog(profiles: &str) -> String {
    format!(r#"{{"profiles":[{profiles}],"postures":[],"native_sources":[]}}"#)
}

fn profile() -> LinuxProfileValues {
    LinuxProfileValues {
        profile_revision_ref: "revision".into(),
        executable_ref: "install:fixture".into(),
        argv_template: vec!["-p".into(), "--mode".into(), "json".into()],
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/var/lib/wefton-state".into(),
        state_home_env: "SECOND_HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/var/lib/wefton-state/auth.json".into(),
            link_target: "/auth/auth.json".into(),
            refresh_access: LinuxMountAccess::ReadOnly,
        },
        extra_read_refs: vec![],
        extra_write_refs: vec![],
        extra_enumeration_refs: vec![],
        env_fixes: BTreeMap::new(),
        additional_env_fixes: Default::default(),
        guest_path: "/second/bin:/usr/bin:/bin".into(),
        transport_settings_ref: "settings".into(),
    }
}

#[test]
fn catalog_profile_prepare_keys_reach_prepare_launch() {
    let prepared_row = GOOD_PROFILE.replace(
        r#""prompt_input_route":"stdin""#,
        r#""prompt_input_route":"stdin","env_file":"/auth/.env","writable_home":"/second-home","model_config":{"format":"json","destination":"/work/models.json","inline":"canary-model-inline-rt9c-f2"}"#,
    );
    let loaded = load_native_catalog(&catalog(&prepared_row)).unwrap();
    assert_eq!(loaded.profiles.len(), 1);
    let prepared = prepare_launch(&loaded.profiles[0], &profile()).unwrap();
    assert_eq!(prepared.mounts.len(), 2);
    assert_eq!(prepared.mounts[0].access, PreparedMountAccess::ReadOnly);
    assert_eq!(prepared.mounts[0].destination, PathBuf::from("/auth/.env"));
    assert_eq!(prepared.mounts[1].access, PreparedMountAccess::ReadWrite);
    assert_eq!(
        prepared.mounts[1].destination,
        PathBuf::from("/second-home")
    );
    assert_eq!(prepared.writable_home, Some(PathBuf::from("/second-home")));
    assert_eq!(
        prepared.extra_env.get("SECOND_HOME").map(String::as_str),
        Some("/second-home")
    );
    assert_eq!(
        prepared.argv_fragment,
        vec![
            "--model-config".to_string(),
            "/work/models.json".to_string()
        ]
    );
    assert_eq!(
        prepared.model_config.as_ref().map(|c| c.inline.as_str()),
        Some("canary-model-inline-rt9c-f2")
    );
}

#[test]
fn catalog_profile_prepare_keys_malformed_refused() {
    for bad in [
        GOOD_PROFILE.replace(
            r#""prompt_input_route":"stdin""#,
            r#""prompt_input_route":"stdin","env_file":"relative/.env""#,
        ),
        GOOD_PROFILE.replace(
            r#""prompt_input_route":"stdin""#,
            r#""prompt_input_route":"stdin","writable_home":true"#,
        ),
        GOOD_PROFILE.replace(
            r#""prompt_input_route":"stdin""#,
            r#""prompt_input_route":"stdin","model_config":{"format":"yaml","destination":"/work/models.json","inline":"x"}"#,
        ),
    ] {
        assert!(
            load_native_catalog(&catalog(&bad)).is_err(),
            "malformed prepare key is refused: {bad}"
        );
    }
}
