#![cfg(target_os = "linux")]

use crate::launch_prepare::{PrepareError, prepare_launch};
use std::collections::BTreeMap;
use wefton_execution_ports::linux_launch_inputs::{
    LinuxMountAccess, LinuxProfileValues, LinuxSignInSpec,
};
use wefton_foundation::core_error::JsonValue;

fn profile(home_env: &str, argv: &[&str], guest_path: &str) -> LinuxProfileValues {
    LinuxProfileValues {
        profile_revision_ref: "revision".into(),
        executable_ref: "install:fixture".into(),
        argv_template: argv.iter().map(|v| v.to_string()).collect(),
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/var/lib/wefton-state".into(),
        state_home_env: home_env.into(),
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
        guest_path: guest_path.into(),
        transport_settings_ref: "settings".into(),
    }
}

fn second_profile() -> LinuxProfileValues {
    profile(
        "SECOND_HOME",
        &["-p", "--mode", "json"],
        "/second/bin:/usr/bin:/bin",
    )
}

fn row(fields: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

#[test]
fn prepare_rejects_relative_prepare_paths() {
    let profile = second_profile();
    for (key, value) in [
        ("env_file", text("relative/.env")),
        ("env_file", text("")),
        ("writable_home", text("relative/home")),
        ("writable_home", JsonValue::Bool(true)),
    ] {
        let bad = row(&[(key, value)]);
        assert_eq!(
            prepare_launch(&bad, &profile),
            Err(PrepareError::InvalidInput {
                reason: if key == "env_file" {
                    "prepare_env_file_invalid"
                } else {
                    "prepare_writable_home_invalid"
                },
            }),
            "{key} is refused"
        );
    }
}

#[test]
fn prepare_rejects_unknown_model_config_shape() {
    let profile = second_profile();
    let unknown_key = row(&[(
        "model_config",
        JsonValue::Object(
            [
                ("format".to_string(), text("json")),
                ("destination".to_string(), text("/work/models.json")),
                ("inline".to_string(), text("x")),
                ("extra".to_string(), text("nope")),
            ]
            .into_iter()
            .collect(),
        ),
    )]);
    assert_eq!(
        prepare_launch(&unknown_key, &profile),
        Err(PrepareError::InvalidInput {
            reason: "prepare_model_config_invalid",
        })
    );
    let bad_format = row(&[(
        "model_config",
        JsonValue::Object(
            [
                ("format".to_string(), text("yaml")),
                ("destination".to_string(), text("/work/models.json")),
                ("inline".to_string(), text("x")),
            ]
            .into_iter()
            .collect(),
        ),
    )]);
    assert_eq!(
        prepare_launch(&bad_format, &profile),
        Err(PrepareError::InvalidInput {
            reason: "prepare_model_config_invalid",
        })
    );
}

#[test]
fn prepare_rejects_unknown_prompt_route() {
    let profile = second_profile();
    let bad = row(&[("prompt_input_route", text("carrier-pigeon"))]);
    assert_eq!(
        prepare_launch(&bad, &profile),
        Err(PrepareError::InvalidInput {
            reason: "prepare_prompt_route_invalid",
        })
    );
}
