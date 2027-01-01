//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::usage_reading::UsageRead;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const LEADER: &str = "leader-1";
const T0: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(T0 + secs)
}

fn unsupported<T>() -> Result<T, WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "recording service".into(),
        details: BTreeMap::new(),
    })
}

// ---------- recording MessageService stub (the injected prod dep seam) ----------

#[derive(Default)]
struct RecordingMessages {
    sent: Mutex<Vec<wefton_contracts::proto_envelope::EnvelopeInput>>,
}

impl RecordingMessages {
    fn to_leader(&self) -> Vec<wefton_contracts::proto_envelope::EnvelopeInput> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.to == LEADER)
            .cloned()
            .collect()
    }
}

impl MessageService for RecordingMessages {
    fn tasks(
        &self,
        _p: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        unsupported()
    }
    fn queued_tasks(
        &self,
        _p: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        unsupported()
    }
    fn eligibility(
        &self,
        _p: &str,
        _b: &[String],
        _e: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        unsupported()
    }
    fn accept_notice(
        &self,
        _c: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        unsupported()
    }
    fn receipt(
        &self,
        _k: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        unsupported()
    }
    fn escalate_wake(
        &self,
        _i: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        unsupported()
    }
    fn settle(
        &self,
        _t: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        unsupported()
    }
    fn send(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        let mut sent = self.sent.lock().unwrap();
        sent.push(input.clone());
        Ok(wefton_contracts::proto_envelope::Envelope {
            schema_version: "1.0".into(),
            message_id: format!("recorded-msg-{}", sent.len()),
            project_id: input.project_id.clone(),
            from: input.from.clone(),
            to: input.to.clone(),
            message_type: input.message_type.clone(),
            body: input.body.clone(),
            idempotency_key: input.idempotency_key.clone(),
            task_id: input.task_id.clone(),
            thread_id: input.thread_id.clone(),
            correlation_id: input.correlation_id.clone(),
            priority: input
                .priority
                .clone()
                .unwrap_or(wefton_contracts::proto_vocab::MessagePriority::Normal),
            response_required: input.response_required.unwrap_or(false),
            context_policy: input.context_policy.clone(),
        })
    }
    fn get_task(&self, _t: &str) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn create_task(
        &self,
        _p: &str,
        _a: &str,
        _d: &str,
        _c: &[String],
        _deps: &[String],
        _as: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn delegate_task(&self, _t: &str, _a: &str, _d: &str) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn report_task(
        &self,
        _t: &str,
        _a: &str,
        _arts: &[JsonValue],
        _checks: &[JsonValue],
        _s: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn cancel_task(&self, _t: &str, _a: &str) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn list_tasks(&self, _p: &str) -> Result<Vec<JsonValue>, WeftonError> {
        unsupported()
    }
    fn inbox(&self, agent: &str, _c: u64, _l: u32) -> Result<JsonValue, WeftonError> {
        let items: Vec<JsonValue> = self
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.to == agent)
            .map(|m| {
                JsonValue::Object(BTreeMap::from([(
                    "text".to_string(),
                    m.body
                        .get("text")
                        .cloned()
                        .unwrap_or(JsonValue::String(String::new())),
                )]))
            })
            .collect();
        Ok(JsonValue::Array(items))
    }
    fn queue(&self, _a: &str, _actor: &str, _c: u64, _l: u32) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn advance_delivery(
        &self,
        _m: &str,
        _a: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _o: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn withdraw_message(&self, _m: &str, _a: &str, _r: &str) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn say_agent(
        &self,
        _r: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
    fn wait_for_events(
        &self,
        _r: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<JsonValue, WeftonError> {
        unsupported()
    }
}

// ---------- stub UsageRead / TokenSource / ForecastSource ----------

#[derive(Default)]
struct RecordingReads {
    history: Mutex<Vec<wefton_contracts::usage_records::QuotaReading>>,
}

impl UsageRead for RecordingReads {
    fn snapshot(
        &self,
        binding: &wefton_contracts::usage_records::UsageBinding,
    ) -> Result<wefton_contracts::usage_records::UsageReadSnapshot, WeftonError> {
        use wefton_contracts::usage_records::*;
        let history = self.history.lock().unwrap().clone();
        let observed = history
            .iter()
            .map(|r| r.observed_at_utc)
            .max()
            .unwrap_or(binding.selected_at);
        let latest = history
            .iter()
            .max_by_key(|r| (r.observed_at_utc, r.sequence))
            .cloned()
            .into_iter()
            .collect::<Vec<_>>();
        Ok(UsageReadSnapshot {
            binding: binding.clone(),
            readings: latest.clone(),
            last_good_readings: latest,
            attempts: vec![ReadAttempt {
                attempt_id: "attempt-1".into(),
                observed_at_utc: observed,
                status: ReadAttemptStatus::Success,
                reason: None,
            }],
            health: UsageBindingHealth {
                project_id: binding.project_id.clone(),
                opaque_source_binding: binding.opaque_source_binding.clone(),
                latest_attempt: ReadAttempt {
                    attempt_id: "attempt-1".into(),
                    observed_at_utc: observed,
                    status: ReadAttemptStatus::Success,
                    reason: None,
                },
                last_success_at: Some(observed),
                failure_episode_id: None,
            },
            history,
            unknown_blocking_windows: Vec::new(),
            applicability_known: true,
            effective_check_minutes: 30,
            observed_at_utc: observed,
        })
    }
}

struct RecordingForecasts;

impl wefton_feature_ports::usage_notice::ForecastSource for RecordingForecasts {
    fn forecast(
        &self,
        _q: &wefton_contracts::usage_records::QuotaIdentity,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageForecast, WeftonError> {
        unsupported()
    }
}

// ---------- production compose setup (f_f_usage_27 pattern) ----------

struct Setup {
    _dir: tempfile::TempDir,
    set: wefton_cli::compose::ServiceSet,
    context: GlobalContext,
}

fn service_setup(tag: &str) -> Setup {
    let dir = tempfile::Builder::new()
        .prefix("SR-WF-14 測試 ")
        .tempdir()
        .expect("acceptance temp dir");
    println!("SR-WF-14 {tag} data_dir={}", dir.path().display());
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "sr-wf-14".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None).unwrap_or_else(|failure| {
        panic!(
            "production compose failed: {} ({:?})",
            failure.cause.message, failure.cause.code
        )
    });
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap_or_else(|error| {
        panic!(
            "production data-dir layout failed: {} ({:?})",
            error.message, error.code
        )
    });
    Setup {
        _dir: dir,
        set,
        context,
    }
}

fn state_of(setup: &Setup) -> Arc<dyn StatePorts> {
    setup
        .set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone()
}

fn seed_project(state: &Arc<dyn StatePorts>) {
    let mut fields = BTreeMap::new();
    fields.insert("name".to_string(), JsonValue::String("sr-wf-14".into()));
    fields.insert(
        "createdAt".to_string(),
        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
    );
    // No background runner: a CLI child that queues work must not start a
    // detached runner that outlives the test's temp dir.
    fields.insert(
        "policy".to_string(),
        JsonValue::Object(
            [(
                "limits".to_string(),
                JsonValue::Object(
                    [(
                        "runner".to_string(),
                        JsonValue::Object(
                            [("auto_start".to_string(), JsonValue::Bool(false))]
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
    );
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields,
            },
        )
        .expect("seed project");
}

fn seed_agent(state: &Arc<dyn StatePorts>, agent_id: &str, runtime: &str, role: &str) {
    let mut selection = BTreeMap::new();
    selection.insert("model".to_string(), JsonValue::String("route".into()));
    selection.insert("effort".to_string(), JsonValue::String("route".into()));
    let mut fields = BTreeMap::new();
    fields.insert("projectId".to_string(), JsonValue::String(PROJECT.into()));
    fields.insert("name".to_string(), JsonValue::String(agent_id.into()));
    fields.insert("role".to_string(), JsonValue::String(role.into()));
    fields.insert(
        "runtimePluginId".to_string(),
        JsonValue::String(runtime.into()),
    );
    fields.insert("modelSelection".to_string(), JsonValue::Object(selection));
    fields.insert("status".to_string(), JsonValue::String("IDLE".into()));
    fields.insert(
        "createdAt".to_string(),
        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
    );
    state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "agents",
            &InsertRecord {
                id: agent_id.into(),
                fields,
            },
        )
        .expect("seed agent");
}

fn seed_leader_lease(state: &Arc<dyn StatePorts>) {
    let mut fields = BTreeMap::new();
    fields.insert("leaderId".to_string(), JsonValue::String(LEADER.into()));
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "actor".to_string(),
        JsonValue::String(format!("agent:{LEADER}")),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("2999-01-01T00:00:00.000Z".into()),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
    );
    state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.into(),
                fields,
            },
        )
        .expect("seed lease");
}

fn seed_leader(state: &Arc<dyn StatePorts>) {
    seed_project(state);
    seed_agent(state, LEADER, "meta.muse", "leader");
    seed_leader_lease(state);
}

fn real_report(setup: &Setup) -> Arc<wefton_usage::report_service::ReportService> {
    let state = state_of(setup);
    let handles = setup.set.handles();
    let execution = setup
        .set
        .execution_inputs()
        .expect("production execution inputs");
    let reads = Arc::new(wefton_usage::read_state::read_state(state.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        state.clone(),
        handles.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        handles.clone(),
        execution.backend.clone(),
        reads.clone(),
        health,
    ));
    let ledger = Arc::new(wefton_usage::budget::budget_ledger(
        state.clone(),
        handles.clone(),
        handles.clone(),
    ));
    let receipts = Arc::new(wefton_usage::accounting::receipt_store(state.clone()));
    Arc::new(wefton_usage::report_service::report_service(
        state,
        handles.clone(),
        handles.clone(),
        handles.clone(),
        receipts,
        ledger,
        query,
    ))
}

fn quota(pool: &str, runtime: &str) -> wefton_contracts::usage_records::QuotaIdentity {
    wefton_contracts::usage_records::QuotaIdentity {
        project_id: PROJECT.into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_id: "src".into(),
        pool: pool.into(),
        window: "weekly".into(),
        model_scope: None,
    }
}

fn reading(
    runtime: &str,
    pool: &str,
    episode: &str,
    when: SystemTime,
    used: f64,
    remaining: f64,
    reset: SystemTime,
) -> wefton_contracts::usage_records::QuotaReading {
    use wefton_contracts::usage_records::*;
    let secs = when
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    QuotaReading {
        quota: quota(pool, runtime),
        record_id: format!("r-{episode}-{secs}"),
        sequence: secs,
        observed_at_utc: when,
        used_percent: Some(used),
        remaining_percent: Some(remaining),
        reset_at_utc: Some(reset),
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: episode.into(),
        source_evidence: UsageSourceEvidence {
            source_id: "src".into(),
            source_version: None,
            runtime_version: None,
            probed_at: Some(when),
            evidence_refs: Vec::new(),
        },
        basis: Some(MeasurementBasis::Measured),
        completeness: ReadingCompleteness::Complete,
        validity: ReadingValidity::Valid,
        reason: None,
        history_incomplete: false,
    }
}

// ---------- N1: pace reminder exactly once per quota episode ----------

#[test]
fn sr_wf_14_n1_pace_reminder_exactly_once_per_episode() {
    let setup = service_setup("pace");
    let state = state_of(&setup);
    seed_leader(&state);
    let handles = setup.set.handles();
    let messages = Arc::new(RecordingMessages::default());
    let reads = Arc::new(RecordingReads::default());
    let report = real_report(&setup);
    let pacing = Arc::new(wefton_usage::pacing_compose::pacing_compose(
        state.clone(),
        messages.clone(),
        handles.clone(),
        handles.clone(),
        reads.clone(),
        Arc::new(RecordingForecasts),
        report,
    ));
    let reset1 = at(86_400);
    reads.history.lock().unwrap().clone_from(&vec![
        reading(
            "meta.muse",
            "pool-a",
            "ep1",
            at(0) - Duration::from_secs(3600),
            10.0,
            90.0,
            reset1,
        ),
        reading("meta.muse", "pool-a", "ep1", at(0), 70.0, 30.0, reset1),
    ]);
    let candidates =
        wefton_usage::pacing_compose::evaluate_pacing(&pacing, PROJECT, "eval-1", at(0))
            .expect("pace evaluation must run");
    assert_eq!(candidates.len(), 1, "one over-pace pool: {candidates:?}");
    let candidate = candidates[0].clone();
    assert!(candidate.body.contains("pool-a"), "{}", candidate.body);
    assert!(candidate.body.contains("weekly"), "{}", candidate.body);
    assert!(
        candidate
            .body
            .contains(&wefton_usage_rules::present::quota_utc_timestamp(reset1)),
        "{}",
        candidate.body
    );
    assert!(
        candidate.body.contains("用量步調提醒"),
        "{}",
        candidate.body
    );
    assert!(
        candidate.body.contains("usage_pace_over_allowance"),
        "{}",
        candidate.body
    );
    let receipt1 = wefton_usage::pacing_compose::submit_candidate(&pacing, &candidate)
        .expect("pace candidate must submit");
    assert_eq!(receipt1.current_leader_id.as_deref(), Some(LEADER));
    assert_eq!(messages.to_leader().len(), 1);
    let sent_body = messages.to_leader()[0]
        .body
        .get("text")
        .and_then(|v| {
            if let JsonValue::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .expect("sent pace text");
    assert!(sent_body.contains("pool-a") && sent_body.contains("用量步調提醒"));

    // +30m and +60m in the same quota episode: same key, no new message.
    for (offset, used_before, used_now) in [(1800_u64, 40.0, 85.0), (3600_u64, 70.0, 95.0)] {
        reads.history.lock().unwrap().clone_from(&vec![
            reading(
                "meta.muse",
                "pool-a",
                "ep1",
                at(offset) - Duration::from_secs(3600),
                used_before,
                100.0 - used_before,
                reset1,
            ),
            reading(
                "meta.muse",
                "pool-a",
                "ep1",
                at(offset),
                used_now,
                100.0 - used_now,
                reset1,
            ),
        ]);
        let again = wefton_usage::pacing_compose::evaluate_pacing(
            &pacing,
            PROJECT,
            "eval-next",
            at(offset),
        )
        .expect("pace evaluation must run again");
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].key, candidate.key);
        let receipt = wefton_usage::pacing_compose::submit_candidate(&pacing, &again[0])
            .expect("re-submit must return the existing receipt");
        assert_eq!(receipt.local_record_id, receipt1.local_record_id);
        assert_eq!(
            messages.to_leader().len(),
            1,
            "exactly one pace message per episode"
        );
    }

    // After reset (new quota_episode_id): exactly one more message.
    let reset2 = at(86_400 + 7200);
    reads.history.lock().unwrap().clone_from(&vec![
        reading("meta.muse", "pool-a", "ep2", at(3600), 5.0, 95.0, reset2),
        reading("meta.muse", "pool-a", "ep2", at(7200), 60.0, 40.0, reset2),
    ]);
    let next = wefton_usage::pacing_compose::evaluate_pacing(&pacing, PROJECT, "eval-2", at(7200))
        .expect("pace evaluation after reset");
    assert_eq!(next.len(), 1);
    assert_ne!(next[0].key, candidate.key);
    let receipt2 = wefton_usage::pacing_compose::submit_candidate(&pacing, &next[0])
        .expect("new episode candidate must submit");
    assert_ne!(receipt2.local_record_id, receipt1.local_record_id);
    assert_eq!(messages.to_leader().len(), 2);
}

// ---------- N2: usage digest lists every pool through the CLI handler ----------

fn cli_setup(tag: &str) -> (tempfile::TempDir, GlobalContext) {
    let setup = service_setup(tag);
    let state = state_of(&setup);
    seed_leader(&state);
    seed_agent(&state, "worker-1", "runtime-b", "worker");
    let reads = wefton_usage::read_state::read_state(state.clone());
    let binding = |runtime: &str, agent: &str| wefton_contracts::usage_records::UsageBinding {
        project_id: PROJECT.into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_binding: String::new(),
        pool_model_associations: Vec::new(),
        selected_at: at(0),
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: Some(agent.into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: false,
    };
    use wefton_contracts::usage_records::{MeasurementBasis, ResetSemantics};
    use wefton_usage_rules::read_parse::{
        NormalizedRead, NormalizedWindow, ReadFailureReason, ReadStage,
    };
    // One answer carries both pools: pool-a with remaining/reset unknown,
    // pool-b complete. A source reports its pools together; separate
    // partial answers would replace each other, and an older answer never
    // wins over a newer attempt. The failed attempt after it exercises
    // the cache fallback with a 600s-old cache.
    let live = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: quota("pool-a", "meta.muse"),
            used_percent: Some(40.0),
            remaining_percent: None,
            reset_at_utc: None,
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: wefton_contracts::usage_records::ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    let good = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: quota("pool-b", "runtime-b"),
            used_percent: Some(20.0),
            remaining_percent: Some(80.0),
            reset_at_utc: Some(at(86_400)),
            reset_semantics: ResetSemantics::FixedReset,
            basis: MeasurementBasis::Measured,
        }],
        completeness: wefton_contracts::usage_records::ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    let mut windows = live.windows;
    windows.extend(good.windows);
    let both = NormalizedRead {
        windows,
        completeness: wefton_contracts::usage_records::ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    wefton_usage::read_state::record_read(
        &reads,
        &binding("meta.muse", LEADER),
        &both,
        at(0) - Duration::from_secs(600),
    )
    .expect("record both pools");
    let failed = NormalizedRead {
        windows: Vec::new(),
        completeness: wefton_contracts::usage_records::ReadingCompleteness::Unknown,
        missing: vec!["weekly".into()],
        reason: Some(ReadFailureReason::ReadFailure),
        stage: Some(ReadStage::Query),
    };
    wefton_usage::read_state::record_read(
        &reads,
        &binding("runtime-b", "worker-1"),
        &failed,
        at(0),
    )
    .expect("record pool-b failure");
    let Setup {
        _dir: dir, context, ..
    } = setup;
    (dir, context)
}

fn run_cli(
    argv: &[&str],
    context: &GlobalContext,
) -> (
    Result<ExitCode, wefton_cli::compose::CompositionFailure>,
    Vec<u8>,
    Vec<u8>,
) {
    let argv: Vec<String> = argv.iter().map(|w| w.to_string()).collect();
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let result = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        wefton::n01_commands::sandbox,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    (result, stdout, stderr)
}

#[test]
fn sr_wf_14_n2_usage_status_lists_every_pool() {
    let (_dir, context) = cli_setup("status");
    let (result, stdout, _stderr) = run_cli(
        &[
            "usage",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:op",
        ],
        &context,
    );
    match &result {
        Ok(exit) => assert_eq!(*exit, ExitCode::Success),
        Err(failure) => panic!("usage status must succeed: {}", failure.cause.message),
    }
    let text = String::from_utf8(stdout).expect("status text is UTF-8");
    assert!(text.contains("pool-a"), "{text}");
    assert!(text.contains("40.0%"), "{text}");
    assert!(text.contains("not known"), "{text}");
    assert!(text.contains("不知道"), "{text}");
    assert!(text.contains("pool-b"), "{text}");
    assert!(text.contains("20.0%"), "{text}");
    assert!(text.contains("cache age: 600s"), "{text}");
    assert!(text.contains("快取年齡：600 秒"), "{text}");
    assert!(text.contains("usage_field_not_known"), "{text}");

    let (result, stdout, _stderr) = run_cli(
        &[
            "usage",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:op",
            "--json",
        ],
        &context,
    );
    match &result {
        Ok(exit) => assert_eq!(*exit, ExitCode::Success),
        Err(failure) => panic!("usage status json must succeed: {}", failure.cause.message),
    }
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("status JSON");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 2, "{value}");
    let pool_a = rows
        .iter()
        .find(|r| r["pool"] == "pool-a")
        .expect("pool-a row");
    assert_eq!(pool_a["used_percent"], serde_json::json!(40.0));
    assert_eq!(pool_a["remaining_percent"], serde_json::Value::Null);
    assert_eq!(pool_a["reset_at_utc"], serde_json::Value::Null);
    let pool_b = rows
        .iter()
        .find(|r| r["pool"] == "pool-b")
        .expect("pool-b row");
    assert_eq!(pool_b["source"], "cache");
    assert_eq!(pool_b["cache_age_secs"], serde_json::json!(600));
    assert_eq!(pool_b["remaining_percent"], serde_json::json!(80.0));

    // A worker actor is refused by the leader/human rule.
    let (result, stdout, _stderr) = run_cli(
        &[
            "usage",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "agent:worker-1",
        ],
        &context,
    );
    let failure = result.expect_err("worker actor must be refused");
    assert_eq!(failure.cause.code, ErrorCode::Forbidden);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("usage_actor_refused".into()))
    );
    assert!(stdout.is_empty());
}

// ---------- N4: cost tier on the leader's catalog list ----------

fn price_json(input: f64, output: f64, verified: JsonValue) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        (
            "input_per_mtok".to_string(),
            JsonValue::Number(JsonNumber::Float(input)),
        ),
        ("cached_input_per_mtok".to_string(), JsonValue::Null),
        (
            "output_per_mtok".to_string(),
            JsonValue::Number(JsonNumber::Float(output)),
        ),
        ("currency".to_string(), JsonValue::String("USD".into())),
        (
            "source".to_string(),
            JsonValue::String("https://example.com/prices".into()),
        ),
        (
            "fetched_at".to_string(),
            JsonValue::String("2026-01-01".into()),
        ),
        ("verified".to_string(), verified),
    ]))
}

#[test]
fn sr_wf_14_n4_catalog_cost_tiers() {
    let setup = service_setup("catalog");
    let state = state_of(&setup);
    let entry = |model: &str, price: Option<JsonValue>| {
        let mut fields = BTreeMap::new();
        fields.insert("cli".to_string(), JsonValue::String("meta.muse".into()));
        fields.insert("model".to_string(), JsonValue::String(model.into()));
        fields.insert(
            "efforts".to_string(),
            JsonValue::Array(vec![JsonValue::String("high".into())]),
        );
        if let Some(price) = price {
            fields.insert("price".to_string(), price);
        }
        JsonValue::Object(fields)
    };
    let catalog = JsonValue::Array(vec![
        entry(
            "model-free",
            Some(price_json(0.0, 0.0, JsonValue::String("free-route".into()))),
        ),
        entry(
            "model-low",
            Some(price_json(1.0, 1.0, JsonValue::Bool(true))),
        ),
        entry(
            "model-mid",
            Some(price_json(8.0, 12.0, JsonValue::Bool(true))),
        ),
        entry(
            "model-high",
            Some(price_json(20.0, 20.0, JsonValue::Bool(true))),
        ),
        entry("model-unknown", None),
    ]);
    let fields = BTreeMap::from([("catalog".to_string(), catalog)]);
    match state.store().get("model-policy", "policy") {
        Ok(Some(existing)) => {
            let version = existing.version;
            state
                .store()
                .update("model-policy", "policy", Some(version), &mut |record| {
                    record.fields = fields.clone();
                    Ok(Some(record.clone()))
                })
                .expect("seed model policy update");
        }
        Ok(None) => {
            state
                .store()
                .insert(
                    "model-policy",
                    &InsertRecord {
                        id: "policy".into(),
                        fields,
                    },
                )
                .expect("seed model policy");
        }
        Err(error) => panic!("read model policy: {error:?}"),
    }
    use wefton_feature_ports::models::ModelService;
    let catalog = setup
        .set
        .handles()
        .catalog()
        .expect("production catalog must list");
    let tier_of = |id: &str| {
        catalog
            .iter()
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("{id} in catalog: {catalog:?}"))
            .cost_tier
            .as_str()
            .to_string()
    };
    assert_eq!(tier_of("model-free"), "free");
    assert_eq!(tier_of("model-low"), "low");
    assert_eq!(tier_of("model-mid"), "mid");
    assert_eq!(tier_of("model-high"), "high");
    assert_eq!(tier_of("model-unknown"), "unknown");
    // Capability/routing fields are untouched by the cost tier.
    let low = catalog
        .iter()
        .find(|e| e.id == "model-low")
        .expect("low row");
    assert_eq!(low.runtime, "meta.muse");
    assert_eq!(low.efforts, vec!["high".to_string()]);
}
