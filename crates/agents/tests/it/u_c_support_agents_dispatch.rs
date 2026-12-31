use std::sync::Arc;
use wefton_foundation::core_error::{JsonValue, WeftonError};
struct L13Poison;
impl wefton_state_ports::store::StorePort for L13Poison {
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_state_ports::audit::AuditPort for L13Poison {
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        panic!("unexpected construction call")
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        panic!("unexpected construction call")
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        panic!("unexpected construction call")
    }
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_state_ports::filesystem::FilesystemPort for L13Poison {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        panic!("unexpected construction call")
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        panic!("unexpected construction call")
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_state_ports::credentials::CredentialPort for L13Poison {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_state_ports::store::StatePorts for L13Poison {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected construction call")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected construction call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected construction call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected construction call")
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_feature_ports::messages::MessageService for L13Poison {
    fn tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn queued_tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        panic!("unexpected construction call")
    }
    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        panic!("unexpected construction call")
    }
    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        panic!("unexpected construction call")
    }
    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        panic!("unexpected construction call")
    }
    fn settle(
        &self,
        _task_id: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected construction call")
    }
    fn send(
        &self,
        _input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        panic!("unexpected construction call")
    }
    fn get_task(&self, _task_id: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[JsonValue],
        _checks: &[JsonValue],
        _summary: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn cancel_task(&self, _task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn list_tasks(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn inbox(&self, _agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn wait_for_events(
        &self,
        _request: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_feature_ports::sessions::SessionService for L13Poison {
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        panic!("unexpected construction call")
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        panic!("unexpected construction call")
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        panic!("unexpected construction call")
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        panic!("unexpected construction call")
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        panic!("unexpected construction call")
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        panic!("unexpected construction call")
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        panic!("unexpected construction call")
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        panic!("unexpected construction call")
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        panic!("unexpected construction call")
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        panic!("unexpected construction call")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        panic!("unexpected construction call")
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<wefton_feature_ports::sessions::RunListRow>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
    fn reconcile_runs(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<Vec<wefton_contracts::platform_recovery_records::RecoveryItem>, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_feature_ports::models::ModelService for L13Poison {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        panic!("unexpected construction call")
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        panic!("unexpected construction call")
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        panic!("unexpected construction call")
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        panic!("unexpected construction call")
    }
    fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_feature_ports::plugins::PluginService for L13Poison {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        panic!("unexpected construction call")
    }
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        panic!("unexpected construction call")
    }
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        panic!("unexpected construction call")
    }
}
impl wefton_execution_ports::clock::ClockPort for L13Poison {
    fn now(&self) -> std::time::SystemTime {
        panic!("unexpected clock read")
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("unexpected clock reconciliation")
    }
}
fn l13_retention() -> [usize; 6] {
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(L13Poison);
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
        state.clone(),
        Arc::new(L13Poison),
    ));
    let messages: Arc<dyn wefton_feature_ports::messages::MessageService> = Arc::new(L13Poison);
    let sessions: Arc<dyn wefton_feature_ports::sessions::SessionService> = Arc::new(L13Poison);
    let models: Arc<dyn wefton_feature_ports::models::ModelService> = Arc::new(L13Poison);
    let plugins: Arc<dyn wefton_feature_ports::plugins::PluginService> = Arc::new(L13Poison);
    let before = [
        Arc::strong_count(&state),
        Arc::strong_count(&registry),
        Arc::strong_count(&messages),
        Arc::strong_count(&sessions),
        Arc::strong_count(&models),
        Arc::strong_count(&plugins),
    ];
    let _dispatch = wefton_agents::agent_dispatch::agent_dispatch(
        state.clone(),
        registry.clone(),
        messages.clone(),
        sessions.clone(),
        models.clone(),
        plugins.clone(),
    );
    let after = [
        Arc::strong_count(&state),
        Arc::strong_count(&registry),
        Arc::strong_count(&messages),
        Arc::strong_count(&sessions),
        Arc::strong_count(&models),
        Arc::strong_count(&plugins),
    ];
    std::array::from_fn(|i| {
        after[i]
            .checked_sub(before[i])
            .expect("retention count decreased")
    })
}
#[test]
fn l13_state_supplied() {
    let retained = l13_retention();
    assert!(retained[0] == 1, "state retained exactly once");
}
#[test]
fn l13_registry_supplied() {
    let retained = l13_retention();
    assert!(retained[1] == 1, "registry retained exactly once");
}
#[test]
fn l13_messages_supplied() {
    let retained = l13_retention();
    assert!(retained[2] == 1, "messages retained exactly once");
}
#[test]
fn l13_sessions_supplied() {
    let retained = l13_retention();
    assert!(retained[3] == 1, "sessions retained exactly once");
}
#[test]
fn l13_models_supplied() {
    let retained = l13_retention();
    assert!(retained[4] == 1, "models retained exactly once");
}
#[test]
fn l13_plugins_supplied() {
    let retained = l13_retention();
    assert!(retained[5] == 1, "plugins retained exactly once");
}
