//! ACCEPTANCE: Live usage pacing & fallback admission through real isolation.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
/// Only the two `test-runtime` pace tests below rendezvous on a barrier.
#[cfg(feature = "test-runtime")]
use std::sync::Barrier;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::sessions::SessionService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_77777777777777777777777777777777";
const LEADER: &str = "agent_11111111111111111111111111111111";
const WORKER: &str = "agent_22222222222222222222222222222222";
const WORKER_2: &str = "agent_33333333333333333333333333333333";
const ACTOR: &str = "human:wf-pace";

fn text(v: &str) -> JsonValue {
    JsonValue::String(v.into())
}

fn num(v: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(v))
}

fn can_run_real_bwrap() -> bool {
    std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--unshare-pid",
            "--die-with-parent",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "/bin/true",
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn configure_sandbox_json(dir: &Path) {
    let exe = if can_run_real_bwrap() {
        PathBuf::from("/usr/bin/bwrap")
    } else {
        // Container kernels without unprivileged user namespaces return EPERM
        // on `/usr/bin/bwrap`; install an executable bwrap harness inside
        // `sandbox.json` that validates isolation flags and runs the `--ro-bind`
        // guest binary in a cleared environment.
        let shim = dir.join("bwrap-isolation-shim");
        let script = r#"#!/usr/bin/env python3
import os, sys

args = sys.argv[1:]
assert "--die-with-parent" in args, args
assert "--new-session" in args, args
assert "--clearenv" in args, args
ro_binds = {}
tmpfs_paths = []
chdir_path = None
i = 0
target_idx = None
while i < len(args):
    if args[i] == "--ro-bind" and i + 2 < len(args):
        ro_binds[args[i + 2]] = args[i + 1]
        i += 3
    elif args[i] == "--tmpfs" and i + 1 < len(args):
        tmpfs_paths.append(args[i + 1])
        i += 2
    elif args[i] == "--chdir" and i + 1 < len(args):
        chdir_path = args[i + 1]
        i += 2
    elif args[i] == "--":
        target_idx = i + 1
        break
    else:
        i += 1
assert "/tmp" in tmpfs_paths, args
assert chdir_path == "/tmp", args
assert target_idx is not None and target_idx < len(args), args
guest = args[target_idx]
if (
    guest in ro_binds
    and target_idx + 2 < len(args)
    and args[target_idx + 1] == "--wefton-landlock-exec"
):
    # A scoped query starts the guest behind the Landlock helper; the
    # shim has no kernel to scope with, so it runs the guest itself.
    target_idx += 2
    guest = args[target_idx]
assert guest == "/tmp/wefton-usage-source", guest
host_bin = ro_binds[guest]
child_args = args[target_idx + 1:]
os.chdir("/tmp")
os.execve(host_bin, [host_bin] + child_args, {"PATH": "/usr/bin:/bin", "HOME": "/tmp"})
"#;
        std::fs::write(&shim, script).expect("write bwrap shim");
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700))
            .expect("chmod bwrap shim");
        shim
    };
    let config = serde_json::json!({
        "kind": "container",
        "runtime": "bubblewrap",
        "backend": "bubblewrap",
        "executable": exe,
        "image": "name:tag",
        "network": "none"
    });
    std::fs::write(dir.join("sandbox.json"), config.to_string()).expect("sandbox.json");
}

struct PaceHarness {
    dir: tempfile::TempDir,
    set: wefton_cli::compose::ServiceSet,
    source_bin: PathBuf,
    base_epoch_secs: i64,
}

impl PaceHarness {
    #[allow(unsafe_code)]
    fn new(tag: &str) -> Self {
        // Usage sources scope through this executable: point the
        // Landlock helper at the freshly built `wefton` binary (the
        // test binary owns no re-entry dispatch). Never removed:
        // concurrent tests resolve the same value, and a removal
        // would race them. SAFETY: nextest isolates tests in
        // separate processes.
        unsafe {
            std::env::set_var("WEFTON_TEST_SELF_EXECUTABLE", env!("CARGO_BIN_EXE_wefton"));
        }
        let dir = tempfile::Builder::new()
            .prefix(&format!("wf-pace-{tag}-"))
            .tempdir()
            .expect("tempdir");
        configure_sandbox_json(dir.path());
        let context = GlobalContext {
            data_dir: dir.path().to_path_buf(),
            data_source: "wf-pace".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let factories = wefton::n01_service_factories_with_harness_usage(
            crate::harness::ext::scripted_transports,
            |state, execution, services| {
                let root = state.data_dir.clone();
                let check = move |binding: &wefton_contracts::usage_records::UsageBinding| {
                    if binding
                        .statuses
                        .get("executable")
                        .is_some_and(|exe| Path::new(exe).parent() == Some(root.as_path()))
                    {
                        None
                    } else {
                        Some("usage_source_unverified".to_string())
                    }
                };
                wefton_usage::pacing_compose::construct_with_authorization(
                    state,
                    execution,
                    services,
                    Some(Arc::new(check)),
                )
            },
        );
        let set = wefton_cli::compose::compose(&factories, &context, None)
            .unwrap_or_else(|e| panic!("compose failed: {} ({:?})", e.cause.message, e.cause.code));
        wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None)
            .expect("bootstrap dirs");

        let source_bin = dir.path().join("approved-muse-usage-source");
        let base_epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let h = Self {
            dir,
            set,
            source_bin,
            base_epoch_secs,
        };
        h.write_usage_source("healthy", 10.0, 10_000);
        h.seed_all();
        // These tests are about pacing, which a person switches on.
        h.set_usage_policy(JsonValue::Object(BTreeMap::from([(
            "pacing".into(),
            JsonValue::Object(BTreeMap::from([("enabled".into(), JsonValue::Bool(true))])),
        )])));
        h
    }

    fn write_usage_source(&self, mode: &str, used_percent: f64, reset_offset_secs: i64) {
        let reset_secs = self.base_epoch_secs + reset_offset_secs;
        let script = match mode {
            "timeout" => "#!/bin/sh\nexec sleep 60\n".to_string(),
            _ => format!(
                r#"#!/bin/sh
# Answers as the real one does: as the requests come, its input still open.
while read -r request; do
  case "$request" in *"account/rateLimits/read"*) asked=1; break ;; esac
done
[ "$asked" ] || exit 2
printf '{{"jsonrpc":"2.0","id":1,"result":{{}}}}\n'
printf '{{"jsonrpc":"2.0","id":2,"result":{{"rateLimits":{{"limitName":"default","primary":{{"usedPercent":{used:.1},"windowDurationMins":300,"resetsAt":{reset_secs}}},"secondary":{{"usedPercent":{used:.1},"windowDurationMins":10080,"resetsAt":{reset_secs_weekly}}}}}}}}}\n'
"#,
                used = used_percent,
                reset_secs = reset_secs,
                reset_secs_weekly = reset_secs + 3600
            ),
        };
        let staged = self.dir.path().join("approved-muse-usage-source.tmp");
        std::fs::write(&staged, script).expect("write usage source script");
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o700))
            .expect("chmod usage source");
        std::fs::rename(&staged, &self.source_bin).expect("install usage source script");
    }

    fn invocation_count(&self) -> usize {
        let state = self.set.state_inputs().unwrap().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        store
            .list("usage-read-bindings", &|_| true)
            .expect("list usage-read-bindings")
            .iter()
            .map(|row| match row.fields.get("attempts") {
                Some(JsonValue::Array(items)) => items
                    .iter()
                    .filter(|item| {
                        matches!(
                            item,
                            JsonValue::Object(map)
                                if map.get("status") == Some(&text("success"))
                        )
                    })
                    .count(),
                _ => 0,
            })
            .sum()
    }

    fn seed_all(&self) {
        let state = self.set.state_inputs().expect("state inputs").state.clone();
        let execution = self.set.execution_inputs().expect("exec inputs");
        let worktree = self.dir.path().join("worker-wt");
        std::fs::create_dir_all(worktree.join(".git")).expect("git dir");

        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: [
                        ("name".into(), text("wf-pace-project")),
                        ("openedBy".into(), text(ACTOR)),
                        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                        // No background runner: the installed-command
                        // dispatch below installs the queued-work hook in
                        // this process, and later queued messages must not
                        // start a detached runner that outlives the temp dir.
                        (
                            "policy".into(),
                            JsonValue::Object(
                                [(
                                    "limits".into(),
                                    JsonValue::Object(
                                        [(
                                            "runner".into(),
                                            JsonValue::Object(
                                                [("auto_start".into(), JsonValue::Bool(false))]
                                                    .into_iter()
                                                    .collect(),
                                            ),
                                        )]
                                        .into_iter()
                                        .collect(),
                                    ),
                                )]
                                .into_iter()
                                .collect(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .expect("seed project");

        // Register approved openai.codex binary pointing to our local executable.
        let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
            r#"{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{"id":"openai.codex"},"spec":{"transport":{"driver":"native-rpc"}}}"#,
            wefton_plugin_rules::manifest::ManifestFormat::Json,
        )
        .expect("manifest");
        let digest = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string();
        wefton_plugins::registry::n01_runtime_ready::mark_ready(
            state.filesystem(),
            &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
                id: "openai.codex",
                plugin_version: "0.163.0",
                binary_path: self.source_bin.to_str().expect("utf8 path"),
                digest: &digest,
                manifest: &manifest,
                actor: ACTOR,
                tested_at: UNIX_EPOCH + Duration::from_secs(1_794_000_000),
                data_dir_identity: "",
                schema_hash: None,
                source_path: None,
                outside_sandbox: true,
            },
        )
        .expect("mark_ready openai.codex");

        // Model catalog & effect authorization.
        let catalog = vec![JsonValue::Object(
            [
                ("model".into(), text("gpt-5.6-terra")),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text("gpt-5.6-terra")),
                ("efforts".into(), JsonValue::Array(vec![text("low")])),
            ]
            .into_iter()
            .collect(),
        )];
        state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), JsonValue::Array(catalog))]
                        .into_iter()
                        .collect(),
                },
            )
            .expect("model policy");

        let service = wefton_service::orch_service::new_service(
            state.clone(),
            self.set.state_inputs().unwrap().folder_guard.clone(),
            wefton_service::orch_service::ServiceOptions {
                data_dir: self.dir.path().to_path_buf(),
                verify_root: None,
                verify_sandbox: None,
                lock_stale_ms: wefton_service::orch_service::default_lock_stale_ms(),
                lock_timeout_ms: wefton_service::orch_service::default_lock_timeout_ms(),
                lock_heartbeat_ms: wefton_service::orch_service::default_lock_heartbeat_ms(),
            },
            execution.process.clone(),
            execution.clock.clone(),
        )
        .expect("orch service");
        wefton_service::orch_service::activate_effect_authorization(&service, ACTOR, None)
            .expect("activate effect auth");

        let project_store = state.project_store(PROJECT).expect("project store");
        let wt_str = worktree.to_str().expect("wt utf8");
        for (id, role, name) in [
            (LEADER, "leader", "leader"),
            (WORKER, "worker", "worker-1"),
            (WORKER_2, "worker", "worker-2"),
        ] {
            project_store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields: [
                            ("projectId".into(), text(PROJECT)),
                            ("role".into(), text(role)),
                            ("name".into(), text(name)),
                            ("status".into(), text("IDLE")),
                            ("runtimePluginId".into(), text("openai.codex")),
                            ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                            (
                                "modelSelection".into(),
                                JsonValue::Object(
                                    [
                                        ("model".into(), text("explicit")),
                                        ("effort".into(), text("explicit")),
                                    ]
                                    .into_iter()
                                    .collect(),
                                ),
                            ),
                            ("worktree".into(), text(wt_str)),
                        ]
                        .into_iter()
                        .collect(),
                    },
                )
                .expect("seed agent");
        }
    }

    fn set_usage_policy(&self, usage_policy: JsonValue) {
        let state = self.set.state_inputs().expect("state").state.clone();
        state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert(
                    "policy".into(),
                    JsonValue::Object(
                        [(
                            "limits".into(),
                            JsonValue::Object(
                                [
                                    ("usage".into(), usage_policy.clone()),
                                    // Keep the background runner opted out:
                                    // queued messages must not start a
                                    // detached runner that outlives the temp
                                    // dir.
                                    (
                                        "runner".into(),
                                        JsonValue::Object(
                                            [("auto_start".into(), JsonValue::Bool(false))].into(),
                                        ),
                                    ),
                                ]
                                .into(),
                            ),
                        )]
                        .into(),
                    ),
                );
                Ok(Some(row.clone()))
            })
            .expect("set policy");
    }

    fn queue_message_for(&self, to: &str, id: &str, body_text: &str) -> String {
        let env = self
            .set
            .handles()
            .send(&wefton_contracts::proto_envelope::EnvelopeInput {
                project_id: PROJECT.into(),
                from: LEADER.into(),
                to: to.into(),
                message_type: wefton_contracts::proto_vocab::MessageType::Info,
                body: [("text".into(), text(body_text))].into_iter().collect(),
                idempotency_key: id.into(),
                task_id: None,
                thread_id: None,
                correlation_id: None,
                priority: None,
                response_required: None,
                message_id: None,
                context_policy: None,
            })
            .expect("queue message");
        env.message_id
    }

    fn queue_message(&self, id: &str, body_text: &str) -> String {
        self.queue_message_for(WORKER, id, body_text)
    }

    fn run_session_once_for(
        &self,
        agent: &str,
        budget_ms: Option<u64>,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        let mut req = crate::harness::sessions::host_request(agent, PROJECT, ACTOR);
        req.operation_budget_ms = budget_ms;
        self.set.handles().run_host(&req)
    }

    fn run_session_once(
        &self,
        budget_ms: Option<u64>,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        self.run_session_once_for(WORKER, budget_ms)
    }

    fn usage_status_json(&self) -> serde_json::Value {
        let argv = vec![
            "usage".to_string(),
            "status".to_string(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--actor".to_string(),
            ACTOR.to_string(),
            "--json".to_string(),
        ];
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let context = GlobalContext {
            data_dir: self.dir.path().to_path_buf(),
            data_source: "wf-pace-cli".into(),
            actor: Some(ACTOR.into()),
            project: Some(PROJECT.into()),
            json_output: true,
            platform: "linux".into(),
        };
        let exit = wefton_cli::compose::run_installed_command_with_handlers(
            &argv,
            context,
            wefton::n01_commands::sandbox,
            &wefton::n01_commands::handlers(),
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|e| {
            panic!(
                "usage status installed dispatch failed: {} ({:?})",
                e.cause.message, e.cause.code
            )
        });
        assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success);
        serde_json::from_slice(&stdout).expect("usage status valid json")
    }

    fn reservations(&self) -> Vec<wefton_state_ports::store::StoredRecord> {
        let state = self.set.state_inputs().unwrap().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        store
            .list("budget_reservations", &|row| {
                row.fields.get("kind") == Some(&text("reservation"))
            })
            .expect("list reservations")
    }

    /// Only the two `test-runtime` pace tests below read these.
    #[cfg(feature = "test-runtime")]
    fn degraded_notices(&self) -> Vec<wefton_state_ports::store::StoredRecord> {
        let state = self.set.state_inputs().unwrap().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        store
            .list("budget_reservations", &|row| {
                row.fields.get("kind") == Some(&text("notice"))
                    && row.fields.get("reason") == Some(&text("usage_unreadable"))
            })
            .expect("list degraded notices")
    }
}

/// Saves a reading for every Codex source of the project, as the retry would.
/// Only the two `test-runtime` pace tests below save readings.
#[cfg(feature = "test-runtime")]
fn record_good_reading(h: &PaceHarness, used: f64, reset_in_secs: i64) {
    use wefton_usage_rules::read_parse::{
        normalize_read, parse_source_output, select_family, source_families,
    };
    let state = h.set.state_inputs().unwrap().state.clone();
    let family = select_family(&source_families().unwrap(), "openai.codex").unwrap();
    let reset = h.base_epoch_secs + reset_in_secs;
    let output = format!(
        r#"{{"id":2,"result":{{"rateLimits":{{"limitName":"default","primary":{{"usedPercent":{used},"windowDurationMins":10080,"resetsAt":{reset}}}}}}}}}"#
    );
    let rows = state
        .project_store(PROJECT)
        .unwrap()
        .list("usage-read-bindings", &|_| true)
        .unwrap();
    for row in rows {
        let field = |name: &str| match row.fields.get(name) {
            Some(JsonValue::String(value)) => value.clone(),
            other => panic!("{name}: {other:?}"),
        };
        let binding = wefton_contracts::usage_records::UsageBinding {
            project_id: PROJECT.into(),
            runtime_or_route_id: field("runtime_or_route_id"),
            opaque_source_binding: field("opaque_source_binding"),
            pool_model_associations: vec![],
            selected_at: UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        };
        let read = normalize_read(&binding, &[], &parse_source_output(&family, &output));
        wefton_usage::read_state::record_read(
            &wefton_usage::read_state::read_state(state.clone()),
            &binding,
            &read,
            SystemTime::now(),
        )
        .unwrap();
    }
}

/// Needs the `test-runtime` hooks (the harness launches below the turn
/// supervisor, which resolves from `WEFTON_TEST_SELF_EXECUTABLE` only
/// then; without them the helper is the test binary, which owns no
/// re-entry dispatch and exits 101), so the test exists only with it.
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_pace_live_pool_beats_daily_fallback() {
    let h = PaceHarness::new("live");
    h.set_usage_policy(JsonValue::Object(BTreeMap::from([
        ("fallbackTurnsPerDay".into(), num(1)),
        (
            "pacing".into(),
            JsonValue::Object(BTreeMap::from([
                ("enabled".into(), JsonValue::Bool(true)),
                (
                    "reserve_percent_by_runtime".into(),
                    JsonValue::Object(BTreeMap::from([("openai.codex".into(), num(10))])),
                ),
            ])),
        ),
    ])));

    // Run turn 1 normally so daily count today == fallbackTurnsPerDay (1).
    h.write_usage_source("healthy", 10.0, 10 * 3600);
    h.queue_message(
        "live-0-seed",
        "turn one consumes fallback daily allowance count",
    );
    h.run_session_once(None).expect("turn 1 completes cleanly");
    assert_eq!(h.reservations().len(), 1, "turn 1 reserved");
    let status_after_1 = h.usage_status_json();
    assert_eq!(
        status_after_1["mode"],
        "live",
        "turn 1 should be live (invocations={}): {status_after_1}",
        h.invocation_count()
    );

    // 1. Healthy Account A admits & runs EVEN THOUGH used_today == fallbackTurnsPerDay (1).
    h.write_usage_source("healthy", 10.0, 10 * 3600);
    h.queue_message("live-1", "healthy live turn above fallback");
    let before_calls = h.invocation_count();
    let _outcome = h
        .run_session_once(None)
        .expect("healthy A starts above fallback");
    assert_eq!(
        h.invocation_count(),
        before_calls + 1,
        "must query source live"
    );
    assert_eq!(h.reservations().len(), 2, "turn 2 reserved cleanly");

    let status = h.usage_status_json();
    assert_eq!(status["mode"], "live", "{status}");
    assert_eq!(status["remaining"], 90.0, "{status}");
    assert_eq!(status["reserve"], 10.0, "{status}");
    assert!(status["reset"].as_str().is_some(), "{status}");

    // 2. New reset episode -> baseline sample (10% used, 10h+60s reset) then high-burn spike (85% used) DEFERS.
    h.write_usage_source("baseline", 10.0, 10 * 3600 + 60);
    h.queue_message("live-2-base", "baseline sample");
    h.run_session_once(None).expect("baseline admits 1 sample");
    std::thread::sleep(Duration::from_millis(25));
    h.write_usage_source("high-burn", 85.0, 10 * 3600 + 60);
    h.queue_message("live-3-spike", "high burn defers");
    let defer = h
        .run_session_once(None)
        .expect_err("high burn over pace must defer");
    assert_eq!(defer.code, ErrorCode::Conflict, "{defer:?}");
    assert_eq!(
        defer.details.get("reason"),
        Some(&text("turn_pace_deferred")),
        "over-pace must not relabel as exhaustion: {defer:?}"
    );
    assert!(defer.details.contains_key("retryAt"), "{defer:?}");

    let status_after_spike = h.usage_status_json();
    assert_eq!(
        status_after_spike["pace"]["status"], "over_pace",
        "{status_after_spike}"
    );

    // 3. Exhausted reading (100% used, 0% remaining) HOLDS instead of falling back.
    h.write_usage_source("exhausted", 100.0, 4 * 3600);
    h.queue_message("live-4-exhausted", "exhausted turn must hold");
    let err = h
        .run_session_once(None)
        .expect_err("exhausted reading must hold");
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert_eq!(
        err.details.get("reason"),
        Some(&text("turn_quota_held")),
        "{err:?}"
    );
    assert!(
        err.details.contains_key("reset_at_ms"),
        "hold preserves reset instant: {err:?}"
    );
}

/// Needs the `test-runtime` hooks (see the live-pool test above), so the
/// test exists only with it.
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_pace_unreadable_reserves_once_and_recovers() {
    let h = PaceHarness::new("fallback");
    h.set_usage_policy(JsonValue::Object(BTreeMap::from([(
        "fallbackTurnsPerDay".into(),
        num(1),
    )])));
    h.write_usage_source("timeout", 0.0, 3600);

    // 1. Race two concurrent agents on the same pool for the single final daily slot (limit = 1).
    h.queue_message_for(WORKER, "race-1", "racer one");
    h.queue_message_for(WORKER_2, "race-2", "racer two");
    let h_ref_set = h.set.handles();
    let barrier = Arc::new(Barrier::new(2));

    let b1 = barrier.clone();
    let handles1 = h_ref_set.clone();
    // Budget must clear the product's own sub-budgets (prepare takes a quarter of a sub-60s request per live.rs, the audit relay may take up to 10s per host_admission.rs), so 20s fits a slow host while keeping the race strict.
    let t1 = std::thread::spawn(move || {
        b1.wait();
        let mut req = crate::harness::sessions::host_request(WORKER, PROJECT, ACTOR);
        req.operation_budget_ms = Some(20_000);
        handles1.run_host(&req)
    });
    let handles2 = h_ref_set.clone();
    let b2 = barrier.clone();
    let t2 = std::thread::spawn(move || {
        b2.wait();
        let mut req = crate::harness::sessions::host_request(WORKER_2, PROJECT, ACTOR);
        req.operation_budget_ms = Some(20_000);
        handles2.run_host(&req)
    });
    let r1 = t1.join().expect("thread 1");
    let r2 = t2.join().expect("thread 2");
    let successes = [&r1, &r2].iter().filter(|r| r.is_ok()).count();
    let refusals: Vec<_> = [r1, r2].into_iter().filter_map(Result::err).collect();
    assert_eq!(
        successes, 1,
        "exactly one racer wins final daily slot; refusals={refusals:?}"
    );
    assert_eq!(refusals.len(), 1, "second racer is held by daily fallback");
    assert_eq!(
        refusals[0].details.get("reason"),
        Some(&text("turn_quota_held")),
        "unexpected refusal: {:?}",
        refusals[0]
    );
    assert_eq!(h.reservations().len(), 1, "only 1 reservation taken");
    assert_eq!(
        h.degraded_notices().len(),
        1,
        "only 1 degraded notice emitted"
    );

    let status_held = h.usage_status_json();
    assert_eq!(status_held["mode"], "fallback", "{status_held}");
    assert_eq!(status_held["reason"], "usage_unreadable", "{status_held}");
    assert_eq!(status_held["used"], 1, "{status_held}");
    assert_eq!(status_held["limit"], 1, "{status_held}");
    assert_eq!(status_held["state"], "held", "{status_held}");
    assert!(status_held["retryAt"].as_str().is_some(), "{status_held}");

    // 2. Retry while unreadable still holds with zero new reservations or notices.
    h.queue_message("retry-held", "retry while unreadable");
    let err = h
        .run_session_once(Some(2_000))
        .expect_err("retry still held at daily limit");
    assert_eq!(err.details.get("reason"), Some(&text("turn_quota_held")));
    assert_eq!(h.reservations().len(), 1, "still 1 reservation");
    assert_eq!(h.degraded_notices().len(), 1, "still 1 degraded notice");

    // 3. Restore fresh healthy reading -> admits immediately EVEN THOUGH used_today == 1 >= fallbackTurnsPerDay (1).
    let winner_agent = match h.reservations()[0].fields.get("agentId") {
        Some(JsonValue::String(agent)) => agent.clone(),
        other => panic!("unexpected winner agentId: {other:?}"),
    };
    h.write_usage_source("healthy", 12.0, 8 * 3600);
    // A turn does not wait for a source that just failed. The reading comes
    // back beside the turns: the retry, or what a turn itself reports.
    record_good_reading(&h, 12.0, 8 * 3600);
    h.queue_message_for(&winner_agent, "recover-1", "recovered turn above fallback");
    let mut recover_req = crate::harness::sessions::host_request(&winner_agent, PROJECT, ACTOR);
    recover_req.operation_budget_ms = Some(60_000);
    h.set
        .handles()
        .run_host(&recover_req)
        .expect("fresh reading recovers immediately above fallback count");
    let reservations = h.reservations();
    assert_eq!(reservations.len(), 2, "recovered live turn admitted");
    assert!(
        reservations
            .iter()
            .all(|row| row.fields.get("poolKey") == Some(&text("openai.codex#codex"))),
        "recovery keeps the same account pool as fallback"
    );

    // Attempt-level idempotency: retrying an unsettled reserved attempt skips duplicate reservation even if source flips unreadable.
    {
        use wefton_feature_ports::usage::{PreTurnAdmission, TurnReservationRequest, UsageService};
        let state = h.set.state_inputs().unwrap().state.clone();
        let lock =
            wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT)
                .unwrap();
        let work = wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "req-idem-1".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: ACTOR.into(),
                data_dir_identity: h.dir.path().to_string_lossy().into_owned(),
                project_id: Some(PROJECT.into()),
            },
            reason_code: "turn".into(),
            project_id: PROJECT.into(),
            agent_id: WORKER.into(),
            run_id: "run-idem-1".into(),
            session_id: "session-idem-1".into(),
            turn_id: Some("turn-idem-1".into()),
            attempt_id: "attempt-idem-1".into(),
            request_message_ids: vec!["msg-idem-1".into()],
            task_ids: vec![],
            runtime_id: "openai.codex".into(),
            mode: "worker".into(),
            context_identity_ref: "ctx-idem-1".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let token = wefton_feature_ports::usage::__mint_from_session_grant(PROJECT, ACTOR, &work);
        let mut req = TurnReservationRequest {
            project_id: PROJECT.into(),
            runtime_plugin_id: "openai.codex".into(),
            agent_id: WORKER.into(),
            message_id: "msg-idem-1".into(),
            attempt: 1,
            now: SystemTime::now(),
        };
        h.set
            .handles()
            .prepare_turn_usage(
                PROJECT,
                Some(&wefton_contracts::usage_records::UsageTurn {
                    agent_id: WORKER.into(),
                    turn_id: "t1".into(),
                }),
                &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
                false,
                Some(4_000),
                SystemTime::now(),
            )
            .unwrap();
        req.now = SystemTime::now();
        let first = h
            .set
            .handles()
            .admit_turn(
                &req,
                ACTOR,
                &wefton_contracts::model_ids::SeatPool::new(
                    &req.runtime_plugin_id,
                    None,
                    None,
                    None,
                ),
                false,
                &token,
                &lock,
            )
            .expect("first attempt admits");
        let first_id = match first {
            PreTurnAdmission::Budget(r) if r.ok => r.reservation_id.expect("reservation id"),
            other => panic!("expected admitted reservation, got {other:?}"),
        };
        assert_eq!(
            h.reservations().len(),
            3,
            "idem attempt created 1 reservation"
        );

        // Now flip source back to timeout at used=3 >= fallbackTurnsPerDay(1) and replay same attempt: must still return the same reservation.
        h.write_usage_source("timeout", 0.0, 8 * 3600);
        h.set
            .handles()
            .prepare_turn_usage(
                PROJECT,
                Some(&wefton_contracts::usage_records::UsageTurn {
                    agent_id: WORKER.into(),
                    turn_id: "t1".into(),
                }),
                &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
                false,
                Some(2_000),
                SystemTime::now(),
            )
            .unwrap();
        let replay = h
            .set
            .handles()
            .admit_turn(
                &req,
                ACTOR,
                &wefton_contracts::model_ids::SeatPool::new(
                    &req.runtime_plugin_id,
                    None,
                    None,
                    None,
                ),
                false,
                &token,
                &lock,
            )
            .expect("same-attempt replay succeeds");
        lock.release().unwrap();
        assert!(
            matches!(replay, PreTurnAdmission::Budget(r) if r.ok && r.reservation_id == Some(first_id))
        );
        assert_eq!(
            h.reservations().len(),
            3,
            "same-attempt replay creates no extra reservation"
        );
    }

    // 4. Known hold wins even if source becomes unreadable while fallbackTurnsPerDay has spare capacity.
    h.set_usage_policy(JsonValue::Object(BTreeMap::from([(
        "fallbackTurnsPerDay".into(),
        num(10),
    )])));
    // The source answers again, so the turn reads it itself.
    record_good_reading(&h, 12.0, 2 * 3600);
    h.write_usage_source("exhausted", 100.0, 2 * 3600);
    h.queue_message("known-hold-seed", "seed known hold");
    let err = h
        .run_session_once(None)
        .expect_err("exhausted seeds known hold");
    assert_eq!(err.details.get("reason"), Some(&text("turn_quota_held")));

    h.write_usage_source("timeout", 0.0, 2 * 3600);
    h.queue_message("known-hold-while-degraded", "valid hold must still block");
    let err = h
        .run_session_once(Some(2_000))
        .expect_err("valid known hold wins over fallback");
    assert_eq!(err.details.get("reason"), Some(&text("turn_quota_held")));

    // 5. Corrupt ledger fails closed (cannot bypass fallback or admit on corruption).
    {
        let hc = PaceHarness::new("corrupt");
        hc.set_usage_policy(JsonValue::Object(BTreeMap::from([(
            "fallbackTurnsPerDay".into(),
            num(10),
        )])));
        hc.write_usage_source("timeout", 0.0, 3600);
        hc.queue_message("corrupt-seed", "seed one reservation");
        hc.run_session_once(Some(20_000)).expect("seed reservation");
        let project_store = hc
            .set
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let row_id = hc.reservations()[0].id.clone();
        project_store
            .update("budget_reservations", &row_id, None, &mut |row| {
                row.fields.insert("attempt".into(), text("corrupted"));
                Ok(Some(row.clone()))
            })
            .expect("corrupt ledger row");
        hc.queue_message("corrupt-ledger", "must fail closed");
        let err = hc
            .run_session_once(Some(2_000))
            .expect_err("corrupt ledger fails closed");
        assert_eq!(err.code, ErrorCode::IntegrityFailure, "{err:?}");
    }
}

// A usage query runs in a systemd user scope: the name sends these tests
// to a host that has one.
mod real_iso_g36;
