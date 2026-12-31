//! ACCEPTANCE:
use std::time::{Duration, Instant};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::transport::{LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_transports::acp_driver::acp_session_config;
use wefton_transports::acp_manifest::{
    LaunchValues, Tier, acp_launch_refusal, embedded_manifests, launch_for, launch_record_json,
};

#[test]
fn verified_manifests_select_the_expected_acp_launch_arguments() {
    let manifests = embedded_manifests();
    for (id, args) in [
        (
            "github.copilot",
            // The isolation/hygiene flags from the program's own
            // --help; --log-dir keeps logs in the session state dir,
            // out of the host-mounted COPILOT_HOME.
            vec![
                "--acp",
                "--no-auto-update",
                "--disable-builtin-mcps",
                "--log-dir",
                "{state_dir}",
                "--no-custom-instructions",
            ],
        ),
        ("xai.grok", vec!["agent", "--no-leader", "stdio"]),
    ] {
        let m = manifests.iter().find(|m| m.id == id).unwrap();
        assert_eq!(m.tier, Tier::Verified, "{id}");
        assert_eq!(m.launch.args, args, "{id}");
        // On Linux the login lives inside the isolated launch. On Windows
        // these logins work only on the host, outside isolation, so the
        // launch is refused instead of started with less protection.
        let refusal = cfg!(target_os = "windows").then_some("acp_login_mode_outside_isolation");
        assert_eq!(acp_launch_refusal(m), refusal, "{id}");
        let launch = launch_for(m, &Default::default()).unwrap();
        let record = launch_record_json(m, &launch);
        let sandbox_argv = wefton_transports::acp_manifest::sandbox_launch_argv(m, &launch);
        assert_eq!(record["mode"], "acp", "{id}");
        assert_eq!(record["runtime_id"], id);
        assert_eq!(
            record["argv_template"],
            serde_json::Value::Array(
                sandbox_argv
                    .iter()
                    .map(|a| serde_json::Value::String(a.clone()))
                    .collect()
            ),
            "{id} catalog argv"
        );
        // The session's own home carries the login: only the sign-in
        // file is bound in from the user's folder, by name.
        if id == "github.copilot" {
            assert_eq!(launch.env["COPILOT_HOME"], "/var/lib/wefton-state/.copilot");
        }
    }
    // agy keeps its native ACP server launch.
    let agy = manifests.iter().find(|m| m.id == "google.agy").unwrap();
    assert_eq!(agy.launch.command, "agy_acp_server");
}

#[test]
fn manifest_argv_is_the_one_flag_source_of_every_launch_row() {
    // The manifest argv is the one flag source of the launch. The
    // native row beside it carries the resolved launch argv whole: no row
    // with one safe flag too few (copilot keeps --acp --no-auto-update,
    // the full help-documented safe form next to the unpack).
    let manifests = embedded_manifests();
    assert_eq!(manifests.len(), 6);
    // This goal owns the grok and copilot rows; the other runtimes need
    // their own goals' template values to resolve a launch.
    for id in ["github.copilot", "xai.grok"] {
        let m = manifests.iter().find(|m| m.id == id).unwrap();
        let launch =
            launch_for(m, &Default::default()).unwrap_or_else(|e| panic!("{}: {e:?}", m.id));
        let record = launch_record_json(m, &launch);
        let catalog_argv = wefton_transports::acp_manifest::sandbox_launch_argv(m, &launch);
        let expected: Vec<serde_json::Value> = catalog_argv
            .iter()
            .map(|a| serde_json::Value::String(a.clone()))
            .collect();
        assert_eq!(
            record["argv_template"],
            serde_json::Value::Array(expected),
            "{}",
            m.id
        );
        if m.id == "github.copilot" {
            assert_eq!(
                record["argv_template"],
                serde_json::json!([
                    "--acp",
                    "--allow-all",
                    "--no-auto-update",
                    "--disable-builtin-mcps",
                    "--log-dir",
                    "/var/lib/wefton-state",
                    "--no-custom-instructions",
                ]),
                "copilot sandbox catalog keeps --allow-all"
            );
        }
        if m.id == "xai.grok" {
            assert_eq!(
                record["argv_template"],
                serde_json::json!(["agent", "--always-approve", "--no-leader", "stdio"]),
            );
        }
    }
}

#[test]
fn unsandboxed_acp_open_omits_profile_sandboxed_args() {
    let manifests = embedded_manifests();
    for id in ["github.copilot", "xai.grok"] {
        let m = manifests.iter().find(|m| m.id == id).unwrap();
        let config = acp_session_config(&open_request(id, None, None), m);
        if cfg!(windows) {
            let error = config.expect_err("host-only login cannot open an isolated session");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(
                    "acp_login_mode_outside_isolation".into()
                ))
            );
            continue;
        }
        let config = config.unwrap();
        if id == "github.copilot" {
            assert!(
                !config.argv.iter().any(|arg| arg == "--allow-all"),
                "probe/open argv: {:?}",
                config.argv
            );
        }
        if id == "xai.grok" {
            assert_eq!(config.argv, vec!["agent", "--no-leader", "stdio"]);
        }
    }
}

fn open_request(runtime_id: &str, model: Option<&str>, effort: Option<&str>) -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project".into(),
            agent_id: "agent".into(),
            session_id: "session".into(),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: runtime_id.into(),
        mode: "acp".into(),
        plugin_version: "1".into(),
        model: wefton_contracts::wire_model::WireModelId::resolve(runtime_id, &[], model),
        effort: effort.map(str::to_owned),
        write_access: RuntimeWriteAccess::Read,
        cwd: std::env::temp_dir(),
        deadline: TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(2),
        },
        cancellation_ref: "verified-launch".into(),
        session_id: None,
        compact: false,
    }
}

#[test]
fn host_only_logins_never_open_an_acp_session_on_windows() {
    // The session open is the last gate before the child starts. A runtime
    // whose Windows login works only on the host is refused there with one
    // bilingual line, whatever model or effort the caller asks for.
    let manifests = embedded_manifests();
    for id in ["github.copilot", "xai.grok", "google.agy"] {
        let m = manifests.iter().find(|m| m.id == id).unwrap();
        assert_eq!(m.login.windows, "hands_on_host", "{id}");
        for (model, effort) in [(None, None), (Some("any-model"), Some("high"))] {
            let opened = acp_session_config(&open_request(id, model, effort), m);
            if cfg!(target_os = "windows") {
                let error = opened
                    .err()
                    .unwrap_or_else(|| panic!("{id} opened on Windows"));
                assert_eq!(error.code, ErrorCode::Unsupported, "{id}");
                assert_eq!(
                    error.message, "Login requires host access / 登入需要主機存取權",
                    "{id}"
                );
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String(
                        "acp_login_mode_outside_isolation".into()
                    )),
                    "{id}"
                );
            } else if id != "google.agy" && model.is_none() {
                // agy keeps its own launch; the generic route opens the others.
                let config = opened.unwrap_or_else(|e| panic!("{id}: {e:?}"));
                // The session resolves the manifest argv ({state_dir} and
                // friends expand); the resolved launch is the expectation.
                let expected = launch_for(m, &LaunchValues { effort, model }).unwrap().args;
                assert_eq!(config.argv, expected, "{id}");
            }
        }
    }
}
