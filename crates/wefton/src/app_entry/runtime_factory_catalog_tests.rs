struct GrokOneShotFactory;
impl RuntimeTransportFactory for GrokOneShotFactory {
    fn runtime_id(&self) -> &str {
        wefton_transports::xai_grok::RUNTIME_ID
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(GrokOneShotMaker)
    }
}
struct GrokOneShotMaker;
impl TransportMaker for GrokOneShotMaker {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        let manifest = wefton_transports::session_oneshot::manifest_transport("xai.grok")?;
        let options = wefton_transports::session_oneshot::OneShotSessionOptions {
            cwd: request.cwd.clone(),
            model: request.model.as_ref().map(|id| id.as_str().to_owned()),
            effort: request.effort.clone(),
            options: Default::default(),
            placeholders: Default::default(),
            instructions: None,
            recap: None,
            write: matches!(request.write_access, RuntimeWriteAccess::Write),
            conversation: false,
            resume: None,
        };
        Ok(Arc::new(
            wefton_transports::session_oneshot::open_one_shot_transport(
                Arc::new(RefusingPort),
                Default::default(),
                manifest,
                options,
            )?
        ))
    }
}
fn grok_request() -> RuntimeOpenRequest {
    let mut request = open_request("agent-fixture", false);
    request.runtime_id = "xai.grok".into();
    request.mode = "one-shot".into();
    request
}
#[cfg(not(feature = "test-runtime"))]
#[test]
fn rt22_production_registry_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let production = production_inputs(root.path());
    assert_eq!(production.transports.len(), 5);
    assert_eq!(production.transports[0].runtime_id(), Some("openai.codex"));
    assert_eq!(production.transports[1].runtime_id(), Some("meta.muse"));
    assert_eq!(production.transports[2].runtime_id(), Some("xai.grok"));
    assert_eq!(production.transports[3].runtime_id(), Some("pi.pi"));
    // The generic ACP factory is appended; existing order unchanged.
    assert_eq!(
        production.transports[4].runtime_id(),
        Some("github.copilot")
    );
    let mut registry = RuntimeFactoryRegistry::default();
    registry.register(Box::new(GrokOneShotFactory)).unwrap();
    assert_eq!(
        registry
            .routers()
            .iter()
            .map(|router| router.runtime_id().unwrap().to_string())
            .collect::<Vec<_>>(),
        vec!["xai.grok"]
    );

    let made = GrokOneShotFactory.maker().make(&grok_request()).unwrap();
    assert!(!made.open_runtime(&grok_request()).unwrap().is_empty());
    let again = production_inputs(root.path());
    assert_eq!(again.transports.len(), 5);
    assert_eq!(again.transports[0].runtime_id(), Some("openai.codex"));
    assert_eq!(again.transports[1].runtime_id(), Some("meta.muse"));
    assert_eq!(again.transports[2].runtime_id(), Some("xai.grok"));
    assert_eq!(again.transports[3].runtime_id(), Some("pi.pi"));
}
#[cfg(not(feature = "test-runtime"))]
#[test]
fn rt20_production_registry_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let inputs = production_inputs(root.path());
    assert_eq!(
        inputs
            .transports
            .iter()
            .map(|transport| transport.runtime_id().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "openai.codex",
            "meta.muse",
            "xai.grok",
            "pi.pi",
            "github.copilot"
        ]
    );
}

#[cfg(target_os = "linux")]
fn write_print_stub(dir: &std::path::Path, stdout: &str, stderr: &str, exit: i32) {
    std::fs::write(dir.join("out.jsonl"), stdout).unwrap();
    std::fs::write(dir.join("err.txt"), stderr).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >received-argv\ncat >received-prompt || exit 9\ntest -s received-prompt || exit 10\ncat '{out}'\ncat '{err}' >&2\nexit {exit}\n",
        out = dir.join("out.jsonl").to_string_lossy(),
        err = dir.join("err.txt").to_string_lossy(),
        exit = exit,
    );
    let path = dir.join("print-stub");
    wefton_testkit::exec_fixture::write_executable(&path, script.as_bytes(), 0o700).unwrap();
}

#[cfg(target_os = "linux")]
struct DenyHostPort {
    spawns: Arc<AtomicUsize>,
}

#[cfg(target_os = "linux")]
fn host_port_must_not_be_used() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "host process port must not be used".into(),
        details: Default::default(),
    }
}

#[cfg(target_os = "linux")]
impl ProcessPort for DenyHostPort {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Err(host_port_must_not_be_used())
    }
    fn spawn_owned(&self, _request: &ProcessSpawnRequest) -> SpawnOutcome {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        SpawnOutcome::Refused(host_port_must_not_be_used())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

#[cfg(target_os = "linux")]
fn muse_open_request(root: &std::path::Path, stdout: &str) -> RuntimeOpenRequest {
    muse_open_request_with(root, stdout, None, None)
}

#[cfg(target_os = "linux")]
fn wire(runtime: &str, model: Option<&str>) -> Option<wefton_contracts::wire_model::WireModelId> {
    wefton_contracts::wire_model::WireModelId::resolve(runtime, &[], model)
}

#[cfg(target_os = "linux")]
fn muse_open_request_with(
    root: &std::path::Path,
    stdout: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> RuntimeOpenRequest {
    let id = wire("meta.muse", model);
    print_open_request(
        root,
        stdout,
        "meta.muse",
        &wefton_transports::meta_muse::linux_args("p", id.as_ref(), effort),
        model,
        effort,
    )
}

#[cfg(target_os = "linux")]
fn print_open_request(
    root: &std::path::Path,
    stdout: &str,
    runtime: &str,
    args: &[String],
    model: Option<&str>,
    effort: Option<&str>,
) -> RuntimeOpenRequest {
    write_print_stub(root, stdout, "", 0);
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let child = process
        .spawn_owned(&ProcessSpawnRequest {
            command: root.join("print-stub").to_str().unwrap().into(),
            argv: args.to_owned(),
            cwd: root.to_owned(),
            environment: Default::default(),
            controls: Default::default(),
            deadline: deadline("print-stub"),
        })
        .into_result()
        .unwrap();
    let mut open = open_request("agent-fixture", false);
    open.runtime_id = runtime.into();
    open.mode = "one-shot".into();
    open.cwd = "/work".into();
    let mut req = spawn_request(Vec::new());
    if runtime == "google.agy" {
        req.policy.work_access = "rw".into();
        open.write_access = RuntimeWriteAccess::Write;
        open.scope.mode = RuntimeWriteAccess::Write;
    }
    open.model = wire(runtime, model);
    open.effort = effort.map(str::to_owned);
    req.model = open.model.clone();
    req.effort = open.effort.clone();
    req.scope = child.tree.scope.clone();
    req.work.scope = req.scope.clone();
    req.work.owner_epoch = child.tree.owner_epoch;
    req.runtime_id = open.runtime_id.clone();
    req.work.runtime_id = open.runtime_id.clone();
    req.version.runtime_id = open.runtime_id.clone();
    req.mode = open.mode.clone();
    req.work.mode = open.mode.clone();
    req.version.mode = open.mode.clone();
    req.cancel_ref = open.cancellation_ref.clone();
    open.plugin_version = req.version.selected_version.clone();
    let started = StartedTree {
        scope: req.scope.clone(),
        work: req.work.clone(),
        selected_version: req.version.clone(),
        tree: child.tree.clone(),
        ..started()
    };
    open.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
        Arc::new(Backend(Mutex::new(Some(child)))),
        req,
        started,
        process,
    ));
    open
}

/// One print turn of 1.5.30 and 1.6.4 as recorded, with another reply.
#[cfg(target_os = "linux")]
const AGY_ANSWER: &str = "{\"conversation_id\":\"565168c3-82cb-427e-9ed9-34da9e8a2abc\",\"status\":\"SUCCESS\",\"response\":\"Report from print mode.\\n\",\"duration_seconds\":1.6,\"num_turns\":1,\"usage\":{\"input_tokens\":11530,\"output_tokens\":13,\"thinking_tokens\":11,\"cache_read_tokens\":0,\"total_tokens\":11543}}\n";

#[cfg(target_os = "linux")]
fn agy_turn(stdout: &str) -> wefton_contracts::turn_contract::TurnResult {
    let root = tempfile::tempdir().unwrap();
    let open = print_open_request(
        root.path(),
        stdout,
        "google.agy",
        &wefton_transports::antigravity::argv_for(None, None),
        None,
        None,
    );
    let transport = AntigravityFactory.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let mut turn = turn_request(&session, "agent-fixture", "turn-agy-json");
    // A reason never repeats the prompt, so it must share no words with it.
    turn.text = "Write the report.".into();
    transport.send_turn(&turn, &mut |_| {}).unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn rt_agy_answer_gives_reply_and_usage() {
    let result = agy_turn(AGY_ANSWER);
    assert_eq!(result.status, TurnStatus::Completed, "{:?}", result.reason);
    let usage = result.usage.expect("the answer counts its tokens");
    assert_eq!(usage.source, "google.agy");
    assert_eq!(usage.counters.input_count, Some(11530));
    assert_eq!(usage.counters.output_count, Some(13));
    assert_eq!(usage.counters.total_count, Some(11543));
}

#[cfg(target_os = "linux")]
#[test]
fn rt_agy_print_banner_uses_last_answer_for_quota_and_draft() {
    use wefton_contracts::turn_contract::FailureClass;
    let limit =
        r#"{"status":"RESOURCE_EXHAUSTED","error_code":429,"response":"Quota resets in 3h"}"#;
    let draft = r#"{"status":"CANCELLED","response":"half an answer"}"#;
    let quota = agy_turn(&format!("starting\n{draft}\n{limit}\nfinished\n"));
    assert_eq!(quota.failure_class, Some(FailureClass::QuotaExhausted));
    assert_eq!(quota.reply, None);
    assert!(quota.quota_windows[0].resets_at.is_some());

    let cancelled = agy_turn(&format!("starting\n{limit}\n{draft}\n"));
    assert_eq!(cancelled.reason.as_deref(), Some("ReportedError"));
    assert_eq!(cancelled.reply.as_deref(), Some("half an answer"));
}

/// Exit code 0 is no success by itself: only the named status is.
#[cfg(target_os = "linux")]
#[test]
fn rt_agy_answer_without_success_is_a_failed_turn_that_keeps_its_words() {
    use wefton_contracts::turn_contract::FailureClass;

    let denied = agy_turn(
        r#"{"status":"ERROR","error":"Model is not available for this account","response":""}"#,
    );
    assert_eq!(denied.failure_class, Some(FailureClass::ModelNotFound));
    assert_eq!(denied.reply, None);
    assert!(
        denied
            .failure_detail
            .unwrap()
            .contains("Model is not available for this account")
    );

    let quota = agy_turn(
        r#"{"status":"RESOURCE_EXHAUSTED","error_code":429,"code_kind":"http","retryable":true,"response":"Quota resets in 3h"}"#,
    );
    assert_eq!(quota.status, TurnStatus::Failed);
    assert_eq!(quota.reason.as_deref(), Some("RateLimited"));
    assert_eq!(quota.failure_class, Some(FailureClass::QuotaExhausted));
    assert_eq!(quota.quota_windows.len(), 1);
    assert!(quota.quota_windows[0].resets_at.is_some());
    assert_eq!(quota.reply, None);
    assert!(
        quota
            .failure_detail
            .as_deref()
            .is_some_and(|text| text.contains("Quota resets in 3h"))
    );

    let short = agy_turn(
        r#"{"status":"RESOURCE_EXHAUSTED","error_code":429,"response":"Quota resets in 3m"}"#,
    );
    assert_eq!(short.failure_class, Some(FailureClass::RateLimited));
    assert!(
        short
            .failure_retry_after_ms
            .is_some_and(|ms| (170_000..=180_000).contains(&ms))
    );

    let answer =
        agy_turn(r#"{"status":"SUCCESS","response":"RESOURCE_EXHAUSTED (429): resets in 3h"}"#);
    assert_eq!(answer.status, TurnStatus::Completed);
    assert_eq!(answer.failure_class, None);

    for (stdout, draft) in [
        (
            r#"{"status":"CANCELLED","response":"half an answer"}"#,
            "half an answer",
        ),
        (r#"{"response":"no status"}"#, "no status"),
    ] {
        let result = agy_turn(stdout);
        assert_eq!(result.status, TurnStatus::Failed, "{stdout}");
        assert_eq!(result.reason.as_deref(), Some("ReportedError"));
        assert_eq!(result.reply.as_deref(), Some(draft));
        assert!(
            result
                .failure_detail
                .as_deref()
                .is_none_or(|text| !text.contains(draft))
        );
    }

    let prose = agy_turn("Permission denied for tool\n");
    assert_eq!(prose.status, TurnStatus::Failed);
    assert_eq!(prose.reason.as_deref(), Some("IncompleteReply"));
    assert_eq!(prose.reply, None);
    assert!(
        prose
            .failure_detail
            .as_deref()
            .is_some_and(|text| text.contains("Permission denied"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rt_agy_retained_print_turn_accepts_only_the_bound_worker() {
    let root = tempfile::tempdir().unwrap();
    let default_id = wire("google.agy", Some("antigravity-default"));
    let mut open = print_open_request(
        root.path(),
        AGY_ANSWER,
        "google.agy",
        &wefton_transports::antigravity::argv_for(
            default_id.as_ref(),
            Some(wefton_transports::antigravity::DEFAULT_EFFORT),
        ),
        Some("antigravity-default"),
        Some(wefton_transports::antigravity::DEFAULT_EFFORT),
    );
    let maker = AntigravityFactory.maker();
    open.model = wire("google.agy", Some("other-model"));
    assert!(maker.make(&open).is_err());
    open.model = wire("google.agy", Some("antigravity-default"));
    let transport = maker.make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let result = transport
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-agy-1"),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed, "{:?}", result.reason);
    assert_eq!(
        result.reply.as_deref().map(str::trim),
        Some("Report from print mode.")
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("received-prompt"))
            .unwrap()
            .trim(),
        "t"
    );
    assert!(maker.make(&open).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn rt_agy_verified_tool_use_flag_reaches_sandboxed_guest() {
    use wefton_execution_ports::linux_launch_inputs::{
        LinuxExecutableValues, LinuxMountAccess, LinuxProfileValues, LinuxSignInSpec,
    };
    let catalog: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../assets/runtimes/runtime_records.json"
    ))
    .expect("production catalog parses");
    let row = catalog["profiles"]
        .as_array()
        .expect("profiles present")
        .iter()
        .find(|row| row["runtime_id"] == "google.agy" && row["mode"] == "one-shot")
        .expect("production agy row present");
    let catalog_argv: Vec<String> = row["argv_template"]
        .as_array()
        .expect("argv_template present")
        .iter()
        .map(|value| value.as_str().expect("argv string").to_owned())
        .collect();
    assert!(
        catalog_argv.contains(&"--dangerously-skip-permissions".to_string()),
        "verified outer-sandbox launches must enable tool use"
    );
    let profile = LinuxProfileValues {
        profile_revision_ref: "native-catalog:google.agy:one-shot".into(),
        executable_ref: "install:antigravity".into(),
        argv_template: catalog_argv,
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/home/agent".into(),
        state_home_env: "HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/home/agent/.gemini/antigravity-cli".into(),
            link_target: "/auth/.gemini/antigravity-cli".into(),
            refresh_access: LinuxMountAccess::ReadWrite,
        },
        extra_read_refs: Vec::new(),
        extra_write_refs: Vec::new(),
        extra_enumeration_refs: Vec::new(),
        env_fixes: Default::default(),
        additional_env_fixes: Default::default(),
        guest_path: "/usr/bin:/bin".into(),
        transport_settings_ref: "settings".into(),
    };
    let executable = LinuxExecutableValues {
        bubblewrap_host_executable: "/bin/bwrap".into(),
        runtime_guest_executable: "/opt/wefton/antigravity".into(),
        runtime_executable_identity: "exe".into(),
        installation_mounts: Vec::new(),
    };
    let (_, argv) = wefton_isolation_backends::linux_exec::runtime_argv(
        &executable,
        &profile,
        None,
        None,
    )
    .expect("production agy template is pinned");
    let guest = argv
        .iter()
        .position(|arg| arg == "/opt/wefton/antigravity")
        .expect("guest binary in final argv");
    let flag = argv
        .iter()
        .position(|arg| arg == "--dangerously-skip-permissions")
        .expect("guest CLI inside the sandbox must get the flag");
    assert!(
        flag > guest,
        "tool-use flag must follow the guest binary: {argv:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rt_muse_one_shot_turn_replies_through_registered_router() {
    let fixture =
        include_str!("../../../transports/tests/it/fixtures/rt24/muse_stream_fixture.jsonl");
    let root = tempfile::tempdir().unwrap();
    let inputs = production_inputs(root.path());
    let router = select(&inputs.transports, "meta.muse");
    let open = muse_open_request(root.path(), fixture);
    let session = router.open_runtime(&open).unwrap();
    assert!(!session.is_empty());
    let mut seen = Vec::new();
    let result = router
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-muse-1"),
            &mut |event| seen.push(event),
        )
        .unwrap();
    assert!(
        result.ok,
        "stub turn failed: status {:?}, reason {:?}, exit {:?}, os {:?}",
        result.status, result.reason, result.exit_code, result.os_error_code,
    );
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("Fixed the bug."));
    let argv = std::fs::read_to_string(root.path().join("received-argv")).unwrap();
    assert!(
        !argv
            .lines()
            .any(|arg| arg == "--model" || arg == "--reasoning-effort"),
        "unnamed muse turn writes no model or level flag: {argv:?}"
    );

    assert_eq!(
        std::fs::read_to_string(root.path().join("received-prompt"))
            .unwrap()
            .trim(),
        "t"
    );
    let allowance = seen
        .iter()
        .find_map(|event| match &event.event {
            TurnEventKind::Progress { detail } => {
                let JsonValue::Object(fields) = detail else {
                    return None;
                };
                let JsonValue::Object(payload) = fields.get("payload")? else {
                    return None;
                };
                if payload.get("kind") != Some(&JsonValue::String("run_usage".into())) {
                    return None;
                }
                payload.get("allowance")
            }
            _ => None,
        })
        .expect("the run_usage turn event carries the allowance");
    let JsonValue::Object(allowance) = allowance else {
        panic!("the allowance is an object");
    };
    let JsonValue::Object(weekly) = allowance.get("weekly").expect("weekly window") else {
        panic!("the weekly window is an object");
    };
    assert_eq!(
        weekly.get("usedPercent"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(27)
        ))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rt_muse_turn_with_a_chosen_pair_serves_it_and_reports_its_model() {
    let fixture =
        include_str!("../../../transports/tests/it/fixtures/rt24/muse_stream_fixture.jsonl");
    let root = tempfile::tempdir().unwrap();
    let inputs = production_inputs(root.path());
    let router = select(&inputs.transports, "meta.muse");
    // A non-default pair, composed by the same one function the outer
    // spawn reads.
    let open = muse_open_request_with(root.path(), fixture, Some("muse-ember-1.1"), Some("low"));
    let session = router.open_runtime(&open).unwrap();
    let result = router
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-muse-pair"),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    let argv = std::fs::read_to_string(root.path().join("received-argv")).unwrap();
    let argv: Vec<&str> = argv.lines().collect();
    let at = argv.iter().position(|arg| *arg == "--model").expect("--model");
    assert_eq!(argv[at + 1], "muse-ember-1.1");
    let at = argv
        .iter()
        .position(|arg| *arg == "--reasoning-effort")
        .expect("--reasoning-effort");
    assert_eq!(argv[at + 1], "low");
    // The program reported another model than requested, with no
    // counters: the turn still carries what really ran.
    assert_eq!(
        result.usage.as_ref().and_then(|usage| usage.model.clone()),
        Some("muse-spark-1.3".to_owned())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rt_agy_turn_with_a_chosen_pair_serves_it() {
    let root = tempfile::tempdir().unwrap();
    let neon = wire("google.agy", Some("gemini-4-neon"));
    let open = print_open_request(
        root.path(),
        AGY_ANSWER,
        "google.agy",
        &wefton_transports::antigravity::argv_for(neon.as_ref(), Some("xhigh")),
        Some("gemini-4-neon"),
        Some("xhigh"),
    );
    let maker = AntigravityFactory.maker();
    let transport = maker.make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let result = transport
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-agy-pair"),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed, "{:?}", result.reason);
    let argv = std::fs::read_to_string(root.path().join("received-argv")).unwrap();
    let argv: Vec<&str> = argv.lines().collect();
    let at = argv.iter().position(|arg| *arg == "--model").expect("--model");
    assert_eq!(argv[at + 1], "gemini-4-neon");
    let at = argv.iter().position(|arg| arg == &"--effort").expect("--effort");
    assert_eq!(argv[at + 1], "xhigh");
}

#[cfg(target_os = "linux")]
#[test]
fn rt_agy_unnamed_turn_writes_no_model_or_level_flag() {
    let root = tempfile::tempdir().unwrap();
    let open = print_open_request(
        root.path(),
        AGY_ANSWER,
        "google.agy",
        &wefton_transports::antigravity::argv_for(None, None),
        None,
        None,
    );
    let maker = AntigravityFactory.maker();
    let transport = maker.make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let result = transport
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-agy-bare"),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed, "{:?}", result.reason);
    let argv = std::fs::read_to_string(root.path().join("received-argv")).unwrap();
    assert!(
        !argv
            .lines()
            .any(|arg| arg == "--model" || arg == "--effort"),
        "unnamed agy turn writes no model or level flag: {argv:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rt_muse_rate_limit_exceeded_takes_the_hold_path() {
    use wefton_feature_ports::{
        commands::GlobalContext,
        compose::{ServiceGraphProfile, service_graph_with_profile, service_handles},
    };
    let fixture =
        include_str!("../../../transports/tests/it/fixtures/rt24/muse_stream_rate_limited.jsonl");
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = GlobalContext {
        data_dir: root.path().into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = std::sync::Arc::new(service_handles(&graph));
    let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let inputs = super::super::execution_inputs::create(&handles, &context, &state, None)
        .unwrap()
        .0;
    let router = select(&inputs.transports, "meta.muse");
    let open = muse_open_request(root.path(), fixture);
    let session = router.open_runtime(&open).unwrap();
    let result = router
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-muse-rate-1"),
            &mut |_| {},
        )
        .unwrap();
    assert!(!result.ok);
    assert_eq!(result.status, TurnStatus::Failed);
    let reason = result.reason.clone().expect("a failure reason");
    assert!(
        reason.contains("RateLimited"),
        "the rate signal reaches the session classifier, got: {reason}; exit {:?}, os {:?}",
        result.exit_code,
        result.os_error_code,
    );
    assert_eq!(
        result.failure_class,
        Some(wefton_session_rules::runtime_failure::FailureClass::RateLimited),
        "the transport types what its own field decided"
    );
    let failure = wefton_session_rules::runtime_failure::turn_failure(
        &wefton_contracts::vendor_fault::VendorFault::from_turn(&result),
        &result.quota_windows,
        None,
        result.failure_retry_after_ms,
        std::time::UNIX_EPOCH,
    );
    assert!(matches!(
        failure.class,
        wefton_session_rules::runtime_failure::FailureClass::RateLimited
    ));

    std::fs::create_dir_all(root.path().join("locks")).unwrap();
    wefton_sessions::runtime_pool_holds::failure(
        state.state.store(),
        &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None),
        1_000_000,
        &failure,
        1,
        3_600_000,
        0.5,
        &mut || Ok(()),
    )
    .unwrap();
    let hold = wefton_usage::runtime_holds::load(
        state.state.store(),
        &wefton_usage::runtime_holds::HoldKey::new("meta.muse", "default").unwrap(),
        1_000_000,
        &mut || Ok(()),
    )
    .unwrap()
    .expect("the rate hold is recorded");
    assert!(matches!(
        hold.kind,
        wefton_usage::runtime_holds::HoldKind::Rate { .. }
    ));
}

#[cfg(target_os = "linux")]
fn muse_factory_deps(
    root: &std::path::Path,
    host: Arc<dyn ProcessPort>,
) -> super::super::runtime_factories::SharedFactoryDeps {
    use wefton_feature_ports::{
        commands::GlobalContext,
        compose::{ServiceGraphProfile, service_graph_with_profile, service_handles},
    };
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let admitted = super::super::n01_sessions::reviewed_identity(&state).unwrap();
    let probe = super::super::n01_compose::scoped_reader(
        state.state.clone(),
        clock.clone(),
        admitted.clone(),
    );
    let parent: wefton_contracts::child_env::ChildEnvironment = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let parent =
        wefton_contracts::child_env::allowlisted_env(&parent, &Default::default(), &[], &[])
            .unwrap();
    super::super::runtime_factories::SharedFactoryDeps {
        levels: None,
        process: host,
        parent,
        clock,
        probe,
        admitted,
        data_dir: root.to_path_buf(),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn rt_muse_turn_uses_retained_backend_process() {
    let fixture =
        include_str!("../../../transports/tests/it/fixtures/rt24/muse_stream_fixture.jsonl");
    let root = tempfile::tempdir().unwrap();
    let host_spawns = Arc::new(AtomicUsize::new(0));
    let deps = muse_factory_deps(
        root.path(),
        Arc::new(DenyHostPort {
            spawns: host_spawns.clone(),
        }),
    );
    let factories = super::super::runtime_factories::production_factories(deps).unwrap();
    let muse = factories
        .iter()
        .find(|factory| factory.runtime_id() == "meta.muse")
        .expect("muse is registered when admitted and present in the shipped registry");
    let open = muse_open_request(root.path(), fixture);

    assert!(matches!(
        open.write_access,
        wefton_execution_ports::transport::RuntimeWriteAccess::Read
    ));
    let bound = open.retained_backend.as_ref().expect("scoped binding");
    assert_eq!(bound.request().policy.role, "worker");
    assert_eq!(bound.request().policy.work_access, "ro");
    assert!(matches!(
        bound.request().policy.network.mode,
        wefton_contracts::platform_policy_records::NetworkMode::None
    ));
    let transport = muse.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    assert!(!session.is_empty());
    let result = transport
        .send_turn(
            &turn_request(&session, "agent-fixture", "turn-muse-seam-1"),
            &mut |_| {},
        )
        .unwrap();
    assert!(
        result.ok,
        "stub turn failed: status {:?}, reason {:?}, exit {:?}, os {:?}",
        result.status, result.reason, result.exit_code, result.os_error_code,
    );
    assert_eq!(result.reply.as_deref(), Some("Fixed the bug."));

    assert_eq!(
        std::fs::read_to_string(root.path().join("received-prompt"))
            .unwrap()
            .trim(),
        "t"
    );
    assert_eq!(host_spawns.load(Ordering::SeqCst), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn rt_muse_missing_binding_fails_closed() {
    let root = tempfile::tempdir().unwrap();
    let host_spawns = Arc::new(AtomicUsize::new(0));
    let deps = muse_factory_deps(
        root.path(),
        Arc::new(DenyHostPort {
            spawns: host_spawns.clone(),
        }),
    );
    let factories = super::super::runtime_factories::production_factories(deps).unwrap();
    let muse = factories
        .iter()
        .find(|factory| factory.runtime_id() == "meta.muse")
        .expect("muse is registered when admitted and present in the shipped registry");
    let mut open = open_request("agent-fixture", false);
    open.runtime_id = "meta.muse".into();
    open.mode = "one-shot".into();
    let error = match muse.maker().make(&open) {
        Ok(_) => panic!("missing binding must fail closed"),
        Err(error) => error,
    };
    assert!(
        error.message.contains("retained_backend"),
        "the error names the missing binding, got: {}",
        error.message
    );
    assert_eq!(host_spawns.load(Ordering::SeqCst), 0);
}

#[rustfmt::skip]
fn muse_prepared_open() -> RuntimeOpenRequest { let mut spawn = spawn_request(Vec::new()); spawn.runtime_id = "meta.muse".into(); spawn.mode = "one-shot".into(); spawn.version.selected_version = "v".into(); spawn.work.runtime_id = "meta.muse".into(); spawn.work.mode = "one-shot".into(); spawn.work.agent_id = "agent-fixture".into(); spawn.cancel_ref = "cancel".into(); let mut open = open_request("agent-fixture", false); open.runtime_id = "meta.muse".into(); open.mode = "one-shot".into(); open.cancellation_ref = "cancel".into(); let evidence = wefton_execution_ports::transport::PreparedMuseEvidence::new(spawn, &open, std::time::Instant::now()).expect("fixture evidence"); let prepared = wefton_execution_ports::transport::PreparedWindowsMuse::seal(evidence, String::from("foreign-fixture-payload")); open.prepared_windows_muse = Some(prepared); open }

#[cfg(target_os = "linux")]
#[test]
fn rt_muse_prepared_stays_closed_until_plan() {
    let factory = super::super::runtime_factories::MuseFactory {
        parent: wefton_contracts::child_env::ChildEnvironment::new(),
        manifest: JsonValue::Null,
    };
    let open = muse_prepared_open();
    let error = factory
        .maker()
        .make(&open)
        .err()
        .expect("prepared route must stay closed");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("prepared_binding_unverified".into())),
    );
    let mut both = open.clone();
    both.retained_backend = Some(binding("agent-fixture"));
    let both_error = factory
        .maker()
        .make(&both)
        .err()
        .expect("exclusive bindings must fail closed");
    assert_eq!(
        reason_of(&both_error),
        Some(&JsonValue::String("prepared_binding_exclusive".into())),
    );
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[path = "runtime_factories_prepared_tests.rs"]
mod prepared_tests;

/// One start function: the spawn proof's launch table matches the
/// production factories on this system: a runtime spawn accepts has a
/// factory whose maker does not refuse it up front.
#[cfg(target_os = "linux")]
#[test]
fn spawn_launch_table_matches_production_factories() {
    use wefton_contracts::runtime_list::aliases as launch;
    let root = tempfile::tempdir().unwrap();
    let host_spawns = Arc::new(AtomicUsize::new(0));
    let deps = muse_factory_deps(
        root.path(),
        Arc::new(DenyHostPort {
            spawns: host_spawns.clone(),
        }),
    );
    let factories = super::super::runtime_factories::production_factories(deps).unwrap();
    let launchable = |id: &str| {
        factories
            .iter()
            .find(|factory| factory.runtime_id() == id)
            .map(|factory| factory.maker().pre_opening_refusal(id).is_ok())
    };
    // Deterministic rows: present and serving, present but refusing,
    // or absent.
    assert_eq!(launchable("openai.codex"), Some(true));
    assert_eq!(launchable("xai.grok"), Some(true));
    assert_eq!(launchable("github.copilot"), Some(true));
    assert_eq!(launchable("pi.pi"), Some(true));
    assert_eq!(launchable("cursor.cursor"), None);
    for id in [
        "openai.codex",
        "xai.grok",
        "github.copilot",
        "pi.pi",
        "cursor.cursor",
    ] {
        assert_eq!(
            launch::launch_supported(id, "linux"),
            launchable(id) == Some(true),
            "{id}"
        );
    }
    // Whatever has a launch path here must not be refused by the table, for
    // every runtime of the release: a new one is held to it by being there.
    let refused: Vec<&str> = factories
        .iter()
        .map(|factory| factory.runtime_id())
        .filter(|id| launchable(id) == Some(true) && !launch::launch_supported(id, "linux"))
        .collect();
    assert_eq!(refused, [""; 0], "launch_supported refuses them");
    // Muse joins the factories only once admitted; when present it serves.
    if let Some(serves) = launchable("meta.muse") {
        assert!(serves);
    }
    assert!(launch::launch_supported("meta.muse", "linux"));
    // Agy registers outside production_factories on Linux; its maker
    // carries no up-front refusal.
    let agy = super::super::runtime_factories::AntigravityFactory;
    assert_eq!(agy.runtime_id(), "google.agy");
    assert!(agy.maker().pre_opening_refusal("google.agy").is_ok());
    assert!(launch::launch_supported("google.agy", "linux"));
}
