//! ACCEPTANCE:
//!
//! `agent set-model --effort` says in its own answer whether the stored
//! conversation goes on or a new one begins at the next turn. Every test
//! enters through the installed CLI dispatch against a temp data dir with
//! agents and stored conversations seeded through the production store.
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_e0000000000000000000000000000001";
const ACTOR: &str = "human:effortnotice";
const CODEX: &str = "agent_e0000000000000000000000000000001";
const COPILOT: &str = "agent_e0000000000000000000000000000002";
const LONELY: &str = "agent_e0000000000000000000000000000003";
const DEMO: &str = "agent_e0000000000000000000000000000004";
const MISSING: &str = "agent_e0000000000000000000000000000099";
const MODEL: &str = "m/1";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| word.to_string()).collect()
}

fn version_handler(
    _: &[String],
    _: &GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

#[allow(clippy::type_complexity)]
fn run_cli(
    argv: &[String],
) -> Result<
    (wefton_cli::cli_output::ExitCode, String, String),
    wefton_foundation::core_error::WeftonError,
> {
    let context = wefton::context_command::resolve_installed_context(argv)?;
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = wefton_cli::compose::run_installed_command_with_handlers(
        argv,
        context,
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    )
    .map_err(|failure| failure.cause)?;
    Ok((
        exit,
        String::from_utf8(stdout).expect("stdout is UTF-8"),
        String::from_utf8(stderr).expect("stderr is UTF-8"),
    ))
}

fn run_ok(argv: &[String]) -> String {
    let (exit, stdout, stderr) = run_cli(argv).expect("installed dispatch succeeds");
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "exit 0: stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(stderr.is_empty(), "no stderr on success: {stderr:?}");
    stdout
}

fn setup() -> harness::Prod {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let text = |value: &str| JsonValue::String(value.into());
    let row = |runtime: &str, model: &str, cli_id: &str| {
        JsonValue::Object(BTreeMap::from([
            ("model".into(), text(model)),
            ("cli".into(), text(runtime)),
            ("cliId".into(), text(cli_id)),
            (
                "efforts".into(),
                JsonValue::Array(vec![text("low"), text("high")]),
            ),
        ]))
    };
    let catalog = JsonValue::Array(vec![
        row("openai.codex", "m1", "m/1"),
        row("openai.codex", "m2", "m/2"),
        row("github.copilot", "m1", "m/1"),
    ]);
    h.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields: BTreeMap::from([("catalog".into(), catalog)]),
            },
        )
        .expect("seed model catalog");
    h
}

fn insert_agent(h: &harness::Prod, id: &str, runtime: &str, model: &str) {
    let text = |value: &str| JsonValue::String(value.into());
    let fields = BTreeMap::from([
        ("projectId".into(), text(PROJECT)),
        ("role".into(), text("worker")),
        ("runtimePluginId".into(), text(runtime)),
        ("status".into(), text("IDLE")),
        ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
        ("modelId".into(), text(model)),
        ("effort".into(), text("low")),
        (
            "modelSelection".into(),
            JsonValue::Object(BTreeMap::from([
                ("model".into(), text("explicit")),
                ("effort".into(), text("explicit")),
            ])),
        ),
    ]);
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .expect("seed agent insert");
}

fn fresh_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis();
    harness::time_fmt::iso_ms(i64::try_from(ms).expect("timestamp fits"))
}

fn seed_conversation(h: &harness::Prod, id: &str) {
    seed_conversation_as(h, id, Some(MODEL), "low", &fresh_now());
}

fn seed_conversation_as(
    h: &harness::Prod,
    id: &str,
    model: Option<&str>,
    effort: &str,
    updated_at: &str,
) {
    let record = wefton_sessions::continuity::RuntimeSessionRecord {
        transport: "test".into(),
        runtime_session_id: format!("sess-{id}"),
        plugin_version: None,
        model: model.map(str::to_owned),
        effort: Some(effort.into()),
        write_access: wefton_execution_ports::transport::RuntimeWriteAccess::Write,
        cwd: std::path::PathBuf::from("/fixture/work"),
        instructions_digest: String::new(),
        role_prompt_sent: true,
        updated_at: updated_at.into(),
    };
    wefton_sessions::continuity::put(h.state_inputs().state.as_ref(), Some(PROJECT), id, &record)
        .expect("seed stored conversation");
}

fn set_model(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer line is JSON"))
        .collect()
}

fn run_set_model(data_dir: &str, agent: &str, model: &str, effort: &str) -> String {
    run_ok(&words(&[
        "agent",
        "set-model",
        agent,
        "--model",
        model,
        "--effort",
        effort,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        data_dir,
    ]))
}

#[test]
fn set_model_says_a_new_conversation_begins_where_the_runtime_cannot_switch() {
    // openai.codex serves over native RPC, which binds effort at open: the
    // changed effort starts a new conversation, and the answer says so.
    let h = setup();
    insert_agent(&h, CODEX, "openai.codex", MODEL);
    seed_conversation(&h, CODEX);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, CODEX, "m/1", "high"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["effort"], serde_json::Value::String("high".into()));
    assert_eq!(
        lines[1]["reason"],
        serde_json::Value::String("effort_restarts_next_turn".into()),
        "{lines:?}"
    );
    let english = lines[1]["messageEn"].as_str().expect("english message");
    assert!(english.contains("low"), "{english}");
    assert!(english.contains("high"), "{english}");
    assert!(english.contains("new conversation"), "{english}");
    let chinese = lines[1]["messageZhTw"].as_str().expect("chinese message");
    assert!(chinese.contains("新的對話"), "{chinese}");
}

#[test]
fn set_model_says_the_conversation_goes_on_where_the_runtime_switches() {
    // github.copilot applies effort in the session, so the stored
    // conversation goes on with the new effort.
    let h = setup();
    insert_agent(&h, COPILOT, "github.copilot", MODEL);
    seed_conversation(&h, COPILOT);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, COPILOT, "m/1", "high"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[1]["reason"],
        serde_json::Value::String("effort_continues_next_turn".into()),
        "{lines:?}"
    );
    let english = lines[1]["messageEn"].as_str().expect("english message");
    assert!(english.contains("goes on"), "{english}");
    let chinese = lines[1]["messageZhTw"].as_str().expect("chinese message");
    assert!(chinese.contains("繼續"), "{chinese}");
}

#[test]
fn set_model_stays_silent_without_a_stored_conversation() {
    // No stored conversation: nothing to continue or restart.
    let h = setup();
    insert_agent(&h, LONELY, "openai.codex", MODEL);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, LONELY, "m/1", "high"));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["effort"], serde_json::Value::String("high".into()));
}

#[test]
fn set_model_stays_silent_when_effort_does_not_change() {
    let h = setup();
    insert_agent(&h, CODEX, "openai.codex", MODEL);
    seed_conversation(&h, CODEX);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, CODEX, "m/1", "low"));
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[test]
fn set_model_refuses_a_non_human_actor_before_any_lookup() {
    // Authorization comes before the agent lookup: a caller without the
    // right gets Forbidden whether the agent exists or not (no existence
    // oracle through NotFound).
    let h = setup();
    insert_agent(&h, CODEX, "openai.codex", MODEL);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    for agent in [CODEX, MISSING] {
        let error = run_cli(&words(&[
            "agent",
            "set-model",
            agent,
            "--model",
            "m/1",
            "--effort",
            "high",
            "--actor",
            "agent:worker",
            "--project",
            PROJECT,
            "--data-dir",
            &data_dir,
        ]))
        .expect_err("a non-human actor is refused");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "{agent}: {error:?}"
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("leader_required".into())),
            "{agent}: {error:?}"
        );
        assert!(
            error.message.contains("wefton message send"),
            "{agent}: {error:?}"
        );
    }
}

fn bwrap_works() -> bool {
    // The admission probe runs the candidate under bwrap; without a
    // working bwrap this test cannot admit, so it skips like the other
    // isolation tests do.
    std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "true",
        ])
        .output()
        .is_ok_and(|output| output.status.success())
}

// POSIX-sh candidate: the probe sandbox always provides /bin/sh. It
// answers `--version` and the ACP `initialize` with a canned session
// resume capability, like the community add unit fixtures do.
const DEMO_SCRIPT: &str = r#"#!/bin/sh
for a in "$@"; do
    if [ "$a" = "--version" ]; then
        echo "demo-acp 1.2.3"
        exit 0
    fi
done
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*|*'"method": "initialize"'*)
            id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9][0-9]*\).*/\1/p')
            if [ -z "$id" ]; then
                id=$(printf '%s' "$line" | sed -n 's/"id":[[:space:]]*\([0-9][0-9]*\).*/\1/p')
            fi
            [ -n "$id" ] || continue
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"demo-acp","version":"1.2.3"},"agentCapabilities":{"loadSession":true}}}\n' "$id"
            ;;
    esac
done
exit 0
"#;

// A community runtime that applies effort in the session: resume with a
// set_config_option effort form, like the shared demo fixture.
const DEMO_MANIFEST: &str = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"(\\d+\\.\\d+\\.\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"server"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"set_config_option","key":"reasoning_effort"},"levels":["low","high"]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":true},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;

fn admit_demo(data_dir: &str) -> tempfile::TempDir {
    // The production admission through the real `runtime community add`:
    // the script candidate plus its manifest, hashed and pinned. The
    // staging dir is returned so the pinned binary stays in place: the
    // admission re-verifies it on every read.
    use sha2::{Digest, Sha256};
    let stage = tempfile::tempdir().expect("admission staging dir");
    let binary = stage.path().join("demo-acp");
    std::fs::write(&binary, DEMO_SCRIPT).expect("stage candidate");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
            .expect("candidate is executable");
    }
    let manifest_path = stage.path().join("demo.json");
    std::fs::write(&manifest_path, DEMO_MANIFEST).expect("stage manifest");
    // The add stores canonical paths, so resolve symlinks (TMPDIR may
    // carry one) before the add runs.
    let binary = binary.canonicalize().expect("canonical binary path");
    let manifest_path = manifest_path
        .canonicalize()
        .expect("canonical manifest path");
    let pin: String = Sha256::digest(std::fs::read(&binary).expect("read candidate"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let (exit, stdout, stderr) = run_cli(&words(&[
        "runtime",
        "community",
        "add",
        "--manifest",
        &manifest_path.to_string_lossy(),
        "--runtime-binary",
        &binary.to_string_lossy(),
        "--pin-sha256",
        &pin,
        "--accept-unverified",
        "--actor",
        ACTOR,
        "--data-dir",
        data_dir,
    ]))
    .expect("installed dispatch succeeds");
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "admission: stdout={stdout:?} stderr={stderr:?}"
    );
    stage
}

#[test]
fn set_model_says_the_conversation_goes_on_for_an_admitted_community_runtime() {
    // unverified.demo applies effort in the session (resume with
    // set_config_option), so the stored conversation goes on — the same
    // helper answers for community runtimes as for embedded ACP ones.
    if !bwrap_works() {
        eprintln!("SKIP community admission: bwrap does not run here");
        return;
    }
    let h = setup();
    let data_dir = h
        .data_dir()
        .canonicalize()
        .expect("canonical data dir")
        .to_string_lossy()
        .into_owned();
    let _stage = admit_demo(&data_dir);
    // A community manifest with models.kind=none offers the single
    // discovered model `runtime-default`; the stored model stays the
    // same so the effort sentence applies.
    insert_agent(&h, DEMO, "unverified.demo", "runtime-default");
    seed_conversation_as(&h, DEMO, Some("runtime-default"), "low", &fresh_now());
    let lines = set_model(&run_set_model(&data_dir, DEMO, "runtime-default", "high"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[1]["reason"],
        serde_json::Value::String("effort_continues_next_turn".into()),
        "{lines:?}"
    );
}

#[test]
fn set_model_says_a_new_conversation_begins_when_the_stored_one_expired() {
    // An expired stored conversation is discarded at the next turn no
    // matter what the effort does, so the answer says so even where the
    // runtime switches effort in the session.
    let h = setup();
    insert_agent(&h, COPILOT, "github.copilot", MODEL);
    seed_conversation_as(&h, COPILOT, Some(MODEL), "low", "2024-01-01T00:00:00.000Z");
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, COPILOT, "m/1", "high"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[1]["reason"],
        serde_json::Value::String("effort_restarts_next_turn".into()),
        "{lines:?}"
    );
}

#[test]
fn set_model_says_a_new_conversation_begins_when_the_stored_model_diverged() {
    // The model changed on an earlier set-model and no turn ran since:
    // the next turn discards the stored conversation on the model
    // mismatch, so the answer says so instead of promising it goes on.
    let h = setup();
    insert_agent(&h, COPILOT, "github.copilot", MODEL);
    seed_conversation_as(&h, COPILOT, Some("m/2"), "low", &fresh_now());
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, COPILOT, "m/1", "high"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[1]["reason"],
        serde_json::Value::String("effort_restarts_next_turn".into()),
        "{lines:?}"
    );
}

#[test]
fn set_model_stays_silent_when_the_model_changes_too() {
    // A model change restarts the conversation on its own; the answer must
    // not blame the effort either way.
    let h = setup();
    insert_agent(&h, CODEX, "openai.codex", MODEL);
    seed_conversation(&h, CODEX);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let lines = set_model(&run_set_model(&data_dir, CODEX, "m/2", "high"));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["modelId"], serde_json::Value::String("m/2".into()));
    assert_eq!(lines[0]["effort"], serde_json::Value::String("high".into()));
}
