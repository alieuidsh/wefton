//! The whole command line of every runtime and route, as it is started.
//!
//! A start is written in one place (`assets/runtimes/runtime_records.json`).
//! A changed word there shows up here, on every route it reaches.

use std::collections::BTreeMap;
use wefton_contracts::runtime_start;
use wefton_contracts::wire_model::WireModelId;
use wefton_execution_ports::linux_launch_inputs::{
    LinuxExecutableValues, LinuxMountAccess, LinuxProfileValues, LinuxSignInSpec,
};
use wefton_foundation::core_error::JsonValue;
use wefton_isolation_backends::linux_exec::runtime_argv;
use wefton_transports::session_oneshot::manifest_transport;

fn row(runtime: &str) -> &'static serde_json::Value {
    runtime_start::record(runtime).unwrap()
}

fn env_text<'a>(env: impl Iterator<Item = (&'a String, &'a String)>) -> String {
    env.map(|(key, value)| format!("{key}={value} ")).collect()
}

fn profile(runtime: &str, mode: &str, argv_template: Vec<String>) -> LinuxProfileValues {
    LinuxProfileValues {
        profile_revision_ref: format!("native-catalog:{runtime}:{mode}"),
        executable_ref: row(runtime)["executable_template"].as_str().unwrap().into(),
        argv_template,
        cwd_alias: "/work".into(),
        state_ref: String::new(),
        state_destination: "/var/lib/wefton-state".into(),
        state_home_env: "HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/state".into(),
            link_target: "/auth".into(),
            refresh_access: LinuxMountAccess::ReadOnly,
        },
        extra_read_refs: vec![],
        extra_write_refs: vec![],
        extra_enumeration_refs: vec![],
        env_fixes: Default::default(),
        additional_env_fixes: Default::default(),
        guest_path: String::new(),
        transport_settings_ref: String::new(),
    }
}

/// The command inside the sandbox; what differs per run is masked.
fn native(
    runtime: &str,
    mode: &str,
    guest: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> String {
    let row = row(runtime);
    let template = runtime_start::linux_argv(runtime);
    let executable = LinuxExecutableValues {
        bubblewrap_host_executable: "/usr/bin/bwrap".into(),
        runtime_guest_executable: guest.into(),
        runtime_executable_identity: String::new(),
        installation_mounts: vec![],
    };
    let model = WireModelId::resolve(runtime, &[], model);
    let (_, argv) = runtime_argv(
        &executable,
        &profile(runtime, mode, template),
        model.as_ref(),
        effort,
    )
    .unwrap();
    let helper = std::env::current_exe()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let env: BTreeMap<String, String> = serde_json::from_value(row["env_fixes"].clone()).unwrap();
    let line: Vec<String> = argv
        .into_iter()
        .map(|arg| {
            if arg == helper {
                "<wefton>".into()
            } else {
                masked(&arg)
            }
        })
        .collect();
    format!("{}{}", env_text(env.iter()), line.join(" "))
}

/// The Muse prompt file has a new name in every run.
fn masked(arg: &str) -> String {
    let Some(at) = arg.find("/tmp/wefton-muse-prompt-") else {
        return arg.into();
    };
    let name = arg[at..].split([' ', ';']).next().unwrap();
    arg.replace(name, "<prompt file>")
}

fn acp(runtime: &str, effort: Option<&str>) -> String {
    use wefton_transports::acp_manifest::{
        LaunchValues, launch_for, manifest_for, sandbox_launch_argv,
    };
    let mut manifest = manifest_for(runtime).unwrap();
    // The two places that only an embedded adapter names.
    for text in manifest
        .launch
        .args
        .iter_mut()
        .chain(manifest.launch.env.values_mut())
    {
        for name in ["codex_path", "pi_wrapper", "uid"] {
            *text = text.replace(&format!("{{{name}}}"), &format!("<{name}>"));
        }
    }
    let values = LaunchValues {
        effort,
        model: None,
    };
    let launch = launch_for(&manifest, &values).unwrap();
    let plain = launch.args.join(" ");
    let boxed = sandbox_launch_argv(&manifest, &launch).join(" ");
    let env = env_text(launch.env.iter());
    let command = &manifest.launch.command;
    format!("{env}{command} {boxed}\n  outside a sandbox: {command} {plain}")
}

fn one_shot(
    manifest: &JsonValue,
    model: Option<&str>,
    effort: Option<&str>,
    write: bool,
) -> String {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_transports::session_oneshot::{OneShotSessionOptions, map_one_shot_launch};
    let options = OneShotSessionOptions {
        cwd: "/work".into(),
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        options: Default::default(),
        placeholders: Default::default(),
        instructions: None,
        recap: None,
        write,
        conversation: false,
        resume: None,
    };
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: "/work".into(),
        environment: Default::default(),
        controls: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "start-lines".into(),
            phase: "test".into(),
            remaining_ms: 1_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let launch = map_one_shot_launch(manifest, &options, "<prompt>", request).unwrap();
    format!(
        "{} {}",
        launch.request.command,
        launch.request.argv.join(" ")
    )
}

#[test]
fn every_runtime_and_route_starts_with_this_command_line() {
    let mut lines = Vec::new();
    let mut add = |name: &str, line: String| lines.push(format!("{name}: {line}"));
    let codex = "/opt/wefton/codex";
    add(
        "codex app-server",
        native("openai.codex", "app-server", codex, None, None),
    );
    for (runtime, guest, chosen) in [
        ("meta.muse", "/opt/wefton/muse", "muse-spark-1.3"),
        ("google.agy", "/opt/wefton/antigravity", "gemini-4-neon"),
        ("pi.pi", "/opt/wefton/pi/pi", "any-model"),
    ] {
        let line = |model, effort| native(runtime, "one-shot", guest, model, effort);
        add(
            &format!("{runtime} linux, model and level"),
            line(Some(chosen), Some("xhigh")),
        );
        add(&format!("{runtime} linux, model"), line(Some(chosen), None));
        add(&format!("{runtime} linux, none"), line(None, None));
    }
    for runtime in [
        "openai.codex",
        "meta.muse",
        "github.copilot",
        "google.agy",
        "xai.grok",
        "pi.pi",
    ] {
        let effort = (runtime == "meta.muse").then_some("high");
        add(&format!("{runtime} acp"), acp(runtime, effort));
    }
    for runtime in ["meta.muse", "xai.grok"] {
        let manifest = manifest_transport(runtime).unwrap();
        for (name, write) in [("read", false), ("write", true)] {
            let line = one_shot(&manifest, Some("m"), Some("high"), write);
            add(&format!("{runtime} spawned, {name}"), line);
        }
        add(
            &format!("{runtime} spawned, none"),
            one_shot(&manifest, None, None, true),
        );
    }
    let found: String = lines
        .iter()
        .flat_map(|line| line.lines())
        .map(|line| format!("{}\n", line.trim_end()))
        .collect();
    // The simulated Linux path is joined with the host path separator.
    let expected = include_str!("fixtures/start_lines.txt").replace(
        "/var/lib/wefton-state/relay.sock",
        &format!(
            "/var/lib/wefton-state{}relay.sock",
            std::path::MAIN_SEPARATOR
        ),
    );
    assert!(found == expected, "the command lines changed:\n{found}");
}
