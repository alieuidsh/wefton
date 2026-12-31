//! ACCEPTANCE:
#[cfg(target_os = "linux")]
use std::time::SystemTime;

#[cfg(target_os = "linux")]
fn fixed_base() -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_750_000_000)
}

#[test]
fn n03_reason_texts_bilingual() {
    let skew = wefton_maintenance::ops_schedule::claim_clock_skew_ms()
        .expect("N03 n03_reason_texts_bilingual: skew returns");
    assert_eq!(
        skew,
        wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_SKEW_MS,
        "N03: documented tolerance"
    );
    for reason in [
        "host_retention_started",
        "host_retention_already_running",
        "host_retention_not_due",
        "host_retention_worker_spawn_failed",
        "host_retention_worker_failed",
        "host_retention_claim_unreadable",
        "host_retention_claim_corrupt",
        "host_retention_release_refused",
        "host_retention_lease_unavailable",
        "host_retention_token_unavailable",
        "host_retention_claim_superseded",
        "host_retention_invalid_host_root",
        "host_retention_projects_capped",
        "host_retention_policy_invalid",
        "maintenance_running",
        "filesystem_boundary_unavailable",
        "project_store_unavailable",
    ] {
        let (en, zh) = wefton_maintenance::ops_schedule::host_retention_reason_text(reason)
            .unwrap_or_else(|| panic!("N03: no text for {reason}"));
        assert!(
            !en.is_empty() && en.chars().all(|c| (c as u32) < 0x80),
            "N03 n03_reason_texts_bilingual: en line for {reason}"
        );
        assert!(
            zh.chars().any(|c| (c as u32) > 0x7F),
            "N03 n03_reason_texts_bilingual: zh-TW line for {reason}"
        );
        assert!(
            !zh.contains(en),
            "N03 n03_reason_texts_bilingual: zh-TW interpolates English for {reason}"
        );
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::fixed_base;
    use std::sync::Arc;
    use std::time::SystemTime;
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    use wefton_state_ports::store::object_lease::ObjectLeasePort;

    pub struct Fixture {
        pub _temp: tempfile::TempDir,
        pub root: std::path::PathBuf,
        pub state: Arc<wefton_storage::st_store::StorageStatePorts>,
        pub process: Arc<wefton_process::tree_supervision::NativeTreeSupervisor>,
        pub _graph: wefton_feature_ports::compose::ServiceGraph,
        #[allow(dead_code)]
        pub handles: wefton_feature_ports::compose::ServiceHandles,
    }

    pub fn setup(tag: &str) -> Fixture {
        let temp = tempfile::Builder::new()
            .prefix("N03 ")
            .tempdir()
            .expect("acceptance temp dir");
        let root = temp.path().canonicalize().expect("canonical data dir");
        std::fs::create_dir_all(root.join("locks")).expect("locks dir");
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: root.clone(),
                lock_timeout: std::time::Duration::from_secs(2),
                max_cache_bytes: 0,
            });
        let audit = wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(2),
                max_segment_bytes: 5_000_000,
            },
        );
        let fs = Arc::new(
            wefton_host_state::fs_boundary::host_filesystem_adapter(&root)
                .expect("bind filesystem adapter"),
        );
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![])
            .expect("open credential store");
        let state = Arc::new(wefton_storage::st_store::storage_state_ports(
            store,
            audit,
            Box::new(fs.as_ref().clone()),
            Box::new(creds),
        ));
        let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        ));
        let graph =
            wefton_feature_ports::compose::service_graph(16).expect("production service graph");
        let handles = wefton_feature_ports::compose::service_handles(&graph);
        println!("N03 {tag} data_dir={}", root.display());
        Fixture {
            _temp: temp,
            root,
            state,
            process,
            _graph: graph,
            handles,
        }
    }

    pub struct ControlledClock {
        pub now: Arc<std::sync::Mutex<SystemTime>>,
    }

    impl wefton_execution_ports::clock::ClockPort for ControlledClock {
        fn now(&self) -> SystemTime {
            *self.now.lock().unwrap()
        }
        fn sleep(&self, _ms: u64) {}
        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "test clock cannot reconcile".into(),
                details: Default::default(),
            })
        }
    }

    pub struct EmptyAgents;

    fn stub_unused(feature: &str) -> WeftonError {
        WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: format!("N03 stub has no {feature}"),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("n03_stub_unused".to_string()),
            )]),
        }
    }

    impl wefton_feature_ports::agents::AgentService for EmptyAgents {
        fn roster(
            &self,
            _project_id: &str,
        ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
            Err(stub_unused("roster"))
        }
        fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
            Err(stub_unused("current_leader"))
        }
        fn admitted_work(
            &self,
            _project_id: &str,
        ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
            Err(stub_unused("admitted_work"))
        }
        fn bindings(
            &self,
            _project_id: &str,
        ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
            Err(stub_unused("bindings"))
        }
        fn capabilities(
            &self,
            _runtime_id: &str,
        ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>
        {
            Err(stub_unused("capabilities"))
        }
        fn wait_agent_lock(
            &self,
            _request: &wefton_feature_ports::agents::AgentLockRequest,
            _wait: std::time::Duration,
        ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
            Err(stub_unused("wait_agent_lock"))
        }
        fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("get_agent"))
        }
        fn resolve_agent_id(
            &self,
            _reference: &str,
            _project_id: Option<&str>,
        ) -> Result<String, WeftonError> {
            Err(stub_unused("resolve_agent_id"))
        }
        fn list_agent_rows(
            &self,
            _project_id: &str,
            _status: Option<&str>,
            _role: Option<&str>,
            _all: bool,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Ok(Vec::new())
        }
        fn spawn_agent(
            &self,
            _request: &wefton_feature_ports::agents::SpawnRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("spawn_agent"))
        }
        fn retire_agent(
            &self,
            _request: &wefton_feature_ports::agents::RetireRequest,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Err(stub_unused("retire_agent"))
        }
        fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
            Err(stub_unused("get_agent_refs"))
        }
        fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("inspect_agent"))
        }
        fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("leader_status"))
        }
        fn transfer_leadership(
            &self,
            _project_id: &str,
            _actor: &str,
            _target_agent_id: &str,
            _expected_epoch: u64,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("transfer_leadership"))
        }
        fn insights_for(
            &self,
            _project_id: &str,
            _actor: &str,
            _since: Option<&str>,
            _group_by: &[String],
            _min_sample: u64,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("insights_for"))
        }
        fn say_agent(
            &self,
            _request: &wefton_feature_ports::messages::SayRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("say_agent"))
        }
        fn ask_agent(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("ask_agent"))
        }
        fn begin_ask(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("begin_ask"))
        }
        fn wait_run(
            &self,
            _run_id: &str,
            _timeout: std::time::Duration,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("wait_run"))
        }
        fn agent_runs(
            &self,
            _agent: Option<&str>,
            _project_id: Option<&str>,
            _finalize: Option<&str>,
            _actor: Option<&str>,
            _force: bool,
            _reason: Option<&str>,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Err(stub_unused("agent_runs"))
        }
        fn request_status(
            &self,
            _project_id: &str,
            _request_message_id: &str,
        ) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("request_status"))
        }
        fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
            Err(stub_unused("runner_status"))
        }
        fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
            Err(stub_unused("active_worktree_count"))
        }
    }

    pub fn claim_id_for(host_root: &std::path::Path) -> String {
        use sha2::Digest as _;
        let mut hasher = sha2::Sha256::new();
        hasher.update(host_root.to_string_lossy().as_bytes());
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn host_pass_count(fx: &Fixture) -> usize {
        use wefton_state_ports::store::StatePorts;
        fx.state
            .audit()
            .read_since(0, &mut |_| {})
            .expect("N03: read audit")
            .iter()
            .filter(|record| record.action == "maintenance.host_pass")
            .count()
    }

    pub fn seed_idle_claim(fx: &Fixture, host_root: &std::path::Path, last_pass: SystemTime) {
        use wefton_state_ports::store::StatePorts;
        let elapsed = last_pass
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("N03: last pass after epoch");
        fx.state
            .store()
            .insert(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &wefton_state_ports::store::InsertRecord {
                    id: claim_id_for(host_root),
                    fields: std::collections::BTreeMap::from([
                        ("token".to_string(), JsonValue::String(String::new())),
                        (
                            "pid".to_string(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                0,
                            )),
                        ),
                        ("process_started_at_ms".to_string(), JsonValue::Null),
                        ("claimed_at_secs".to_string(), JsonValue::Null),
                        ("claimed_at_nanos".to_string(), JsonValue::Null),
                        (
                            "last_pass_secs".to_string(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                elapsed.as_secs(),
                            )),
                        ),
                        (
                            "last_pass_nanos".to_string(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                u64::from(elapsed.subsec_nanos()),
                            )),
                        ),
                    ]),
                },
            )
            .expect("N03: seed idle claim");
    }

    pub fn seed_owned_claim(
        fx: &Fixture,
        host_root: &std::path::Path,
        token: &str,
        pid: u32,
        started: Option<SystemTime>,
        claimed: SystemTime,
        last_pass: SystemTime,
    ) {
        use wefton_state_ports::store::StatePorts;
        let millis = |at: SystemTime| {
            at.duration_since(SystemTime::UNIX_EPOCH)
                .expect("N03: time after epoch")
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        };
        let parts = |at: SystemTime| {
            let elapsed = at
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("N03: time after epoch");
            (elapsed.as_secs(), u64::from(elapsed.subsec_nanos()))
        };
        let (claimed_secs, claimed_nanos) = parts(claimed);
        let (last_secs, last_nanos) = parts(last_pass);
        let mut fields = std::collections::BTreeMap::from([
            ("token".to_string(), JsonValue::String(token.to_string())),
            (
                "pid".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    u64::from(pid),
                )),
            ),
            (
                "claimed_at_secs".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    claimed_secs,
                )),
            ),
            (
                "claimed_at_nanos".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    claimed_nanos,
                )),
            ),
            (
                "last_pass_secs".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    last_secs,
                )),
            ),
            (
                "last_pass_nanos".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    last_nanos,
                )),
            ),
        ]);
        match started.map(millis) {
            Some(started) => {
                fields.insert(
                    "process_started_at_ms".to_string(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(started)),
                );
            }
            None => {
                fields.insert("process_started_at_ms".to_string(), JsonValue::Null);
            }
        }
        fx.state
            .store()
            .insert(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &wefton_state_ports::store::InsertRecord {
                    id: claim_id_for(host_root),
                    fields,
                },
            )
            .expect("N03: seed owned claim");
    }

    /// Bury the log under `count` unrelated records. The first goes through
    /// the real append; the others continue its hash chain in one write: each
    /// append reads the active log again, so a deep log takes half a minute.
    pub fn append_noise(fx: &Fixture, count: usize) {
        use wefton_foundation::core_error::JsonNumber;
        use wefton_state_ports::store::StatePorts;
        use wefton_storage::st_audit_log::{append_synced, canonical_json, record_hash};
        if count == 0 {
            return;
        }
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "test:n03",
            "n03.noise",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .expect("N03: sanitize noise");
        let first = fx
            .state
            .audit()
            .append(&event, &mut |_| {})
            .expect("N03: append noise");
        let JsonValue::Object(mut row) = first.raw else {
            panic!("N03: a stored record is an object");
        };
        let (mut seq, mut hash) = (first.seq, first.hash);
        let mut lines = String::new();
        for _ in 1..count {
            seq += 1;
            row.remove("hash");
            row.insert(
                "seq".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(seq)),
            );
            row.insert("prev_hash".to_string(), JsonValue::String(hash.clone()));
            hash = record_hash(&hash, &JsonValue::Object(row.clone()));
            row.insert("hash".to_string(), JsonValue::String(hash.clone()));
            lines.push_str(&canonical_json(&JsonValue::Object(row.clone())));
            lines.push('\n');
        }
        if !lines.is_empty() {
            append_synced(&fx.root.join("audit.log"), lines.as_bytes()).expect("N03: write noise");
        }
        let read = fx
            .state
            .audit()
            .read_since(first.seq, &mut |_| {})
            .expect("N03: the chain of the noise holds");
        assert!(read.last().is_some_and(|record| record.seq == seq));
    }

    pub fn host_failure_count(fx: &Fixture) -> usize {
        use wefton_state_ports::store::StatePorts;
        fx.state
            .audit()
            .read_since(0, &mut |_| {})
            .expect("N03: read audit")
            .iter()
            .filter(|record| record.action == "maintenance.host_failure")
            .count()
    }

    /// Append a host-failure audit event shaped exactly as the production
    /// recorder shapes it: the post-state of a tick whose durable write
    /// failed while its audit append succeeded.
    pub fn append_host_failure_event(
        fx: &Fixture,
        host_root: &std::path::Path,
        reason: &str,
    ) -> wefton_state_ports::audit::AuditRecord {
        use wefton_state_ports::store::StatePorts;
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "system:maintenance",
            "maintenance.host_failure",
            &JsonValue::String(host_root.to_string_lossy().into_owned()),
            &JsonValue::Null,
            &JsonValue::Object(
                [("reason".to_string(), JsonValue::String(reason.to_string()))].into(),
            ),
            &wefton_foundation::redact::held_value_registry(),
        )
        .expect("N03: sanitize host failure");
        fx.state
            .audit()
            .append(&event, &mut |_| {})
            .expect("N03: append host failure")
    }

    /// Append a host-pass audit event shaped exactly as the production
    /// worker shapes it, carrying the given pass tick: the post-state of
    /// a pass whose clear write failed while its audit append succeeded.
    pub fn append_host_pass_event(
        fx: &Fixture,
        host_root: &std::path::Path,
        pass_tick: u64,
    ) -> wefton_state_ports::audit::AuditRecord {
        use wefton_state_ports::store::StatePorts;
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "system:maintenance",
            "maintenance.host_pass",
            &JsonValue::String(host_root.to_string_lossy().into_owned()),
            &JsonValue::Null,
            &JsonValue::Object(
                [
                    (
                        "projects".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                    (
                        "passId".to_string(),
                        JsonValue::String("n03-simulated-pass".to_string()),
                    ),
                    (
                        "pass_tick".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            pass_tick,
                        )),
                    ),
                ]
                .into(),
            ),
            &wefton_foundation::redact::held_value_registry(),
        )
        .expect("N03: sanitize host pass");
        fx.state
            .audit()
            .append(&event, &mut |_| {})
            .expect("N03: append host pass")
    }

    pub fn newest_audit_seq(fx: &Fixture) -> u64 {
        use wefton_state_ports::store::StatePorts;
        fx.state
            .audit()
            .read_since(0, &mut |_| {})
            .expect("N03: read audit")
            .iter()
            .map(|record| record.seq)
            .max()
            .unwrap_or(0)
    }

    /// Write the cleared status record directly: the post-state of a pass
    /// that cleared. The legacy `event_seq` is still written so tests can
    /// prove status reads leave it untouched; it is never compared.
    /// Status assertions still go through the production surfaces.
    pub fn write_cleared_record(
        fx: &Fixture,
        host_root: &std::path::Path,
        at: SystemTime,
        seq: u64,
    ) {
        use wefton_state_ports::store::StatePorts;
        let elapsed = at
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("N03: time after epoch");
        let mut fields = std::collections::BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("cleared".to_string()),
            ),
            (
                "job".to_string(),
                JsonValue::String(host_root.to_string_lossy().into_owned()),
            ),
            (
                "cleared_at_secs".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    elapsed.as_secs(),
                )),
            ),
            (
                "cleared_at_nanos".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    u64::from(elapsed.subsec_nanos()),
                )),
            ),
            (
                "tick".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
            (
                "event_seq".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq)),
            ),
        ]);
        let id = claim_id_for(host_root);
        match fx
            .state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                &id,
            )
            .expect("N03: read status record")
        {
            Some(record) => {
                fx.state
                    .store()
                    .update(
                        wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                        &id,
                        Some(record.version),
                        &mut |draft| {
                            draft.fields.append(&mut fields);
                            draft.fields.remove("failed_at_secs");
                            draft.fields.remove("failed_at_nanos");
                            draft.fields.remove("reason");
                            Ok(None)
                        },
                    )
                    .expect("N03: rewrite cleared record");
            }
            None => {
                fx.state
                    .store()
                    .insert(
                        wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                        &wefton_state_ports::store::InsertRecord { id, fields },
                    )
                    .expect("N03: insert cleared record");
            }
        }
    }

    /// Make the production audit log read-only (or writable again) to
    /// fail real audit appends while reads keep working.
    pub fn set_audit_writable(fx: &Fixture, writable: bool) {
        set_audit_mode(fx, if writable { 0o644 } else { 0o444 });
    }

    /// Set the production audit log mode directly (0o000 also fails reads).
    pub fn set_audit_mode(fx: &Fixture, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            fx.root.join("audit.log"),
            std::fs::Permissions::from_mode(mode),
        )
        .expect("N03: chmod audit log");
    }

    /// Prove the unreadable audit refuses reads (a root user bypasses
    /// permission bits, so fail loudly instead of testing nothing).
    pub fn assert_audit_read_fails(fx: &Fixture) {
        use wefton_state_ports::store::StatePorts;
        assert!(
            fx.state.audit().read_since(0, &mut |_| {}).is_err(),
            "N03: the unreadable audit refuses reads"
        );
    }

    /// Prove the read-only audit refuses appends (a root user bypasses
    /// permission bits, so fail loudly instead of testing nothing).
    pub fn assert_audit_append_fails(fx: &Fixture) {
        use wefton_state_ports::store::StatePorts;
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "test:n03",
            "n03.probe",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .expect("N03: sanitize probe");
        assert!(
            fx.state.audit().append(&event, &mut |_| {}).is_err(),
            "N03: the read-only audit refuses appends"
        );
    }

    /// Run one host tick through the production entry point with an
    /// explicit tick time, returning the outcome and the collected warns.
    /// Unlike the CLI surface this runs no per-project maintenance, so it
    /// works with a read-only audit log.
    pub fn run_host_tick(
        fx: &Fixture,
        now: SystemTime,
    ) -> (
        Result<wefton_maintenance::ops_schedule::RetentionStart, WeftonError>,
        Vec<String>,
    ) {
        run_host_tick_with_state(fx, fx.state.as_ref(), now)
    }

    /// Direct production tick through the given ports (fault-injecting
    /// wrappers go here); the CLI-equivalent assertions still apply.
    pub fn run_host_tick_with_state(
        fx: &Fixture,
        state: &dyn wefton_state_ports::store::StatePorts,
        now: SystemTime,
    ) -> (
        Result<wefton_maintenance::ops_schedule::RetentionStart, WeftonError>,
        Vec<String>,
    ) {
        let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
        let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
        let agents = EmptyAgents;
        let lease = wefton::store_lease::open_store_lease_service(&fx.root);
        let probe = wefton::store_lease::native_owner_probe();
        let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
            data_dir: fx.root.clone(),
            project: if_due_project_record(),
            host_root: fx.root.clone(),
            engine: None,
            now,
        };
        let mut warns = Vec::new();
        let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
            state,
            process.as_ref(),
            &engine,
            &agents,
            &lease,
            probe.as_ref(),
            &request,
            &mut |line| warns.push(line.to_string()),
        );
        (outcome, warns)
    }

    /// Whether the host claim currently holds a pending pass completion.
    /// The marker field name mirrors the production claim writer (its
    /// constant is not exported to integration tests).
    pub fn claim_has_pending(fx: &Fixture, host_root: &std::path::Path) -> bool {
        use wefton_state_ports::store::StatePorts;
        fx.state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &claim_id_for(host_root),
            )
            .expect("N03: read claim")
            .is_some_and(|row| row.fields.contains_key("pending_host_pass_projects"))
    }

    pub fn set_claim_last_pass(fx: &Fixture, host_root: &std::path::Path, last_pass: SystemTime) {
        use wefton_state_ports::store::StatePorts;
        let elapsed = last_pass
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("N03: last pass after epoch");
        let id = claim_id_for(host_root);
        let record = fx
            .state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &id,
            )
            .expect("N03: read claim")
            .expect("N03: claim exists");
        let mut pending = std::collections::BTreeMap::from([
            (
                "last_pass_secs".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    elapsed.as_secs(),
                )),
            ),
            (
                "last_pass_nanos".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    u64::from(elapsed.subsec_nanos()),
                )),
            ),
        ]);
        fx.state
            .store()
            .update(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &id,
                Some(record.version),
                &mut |draft| {
                    draft.fields.append(&mut pending);
                    Ok(None)
                },
            )
            .expect("N03: rewrite claim last pass");
    }

    pub fn set_claim_token(fx: &Fixture, host_root: &std::path::Path, token: &str) {
        use wefton_state_ports::store::StatePorts;
        let id = claim_id_for(host_root);
        let record = fx
            .state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &id,
            )
            .expect("N03: read claim")
            .expect("N03: claim exists");
        fx.state
            .store()
            .update(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &id,
                Some(record.version),
                &mut |draft| {
                    draft
                        .fields
                        .insert("token".to_string(), JsonValue::String(token.to_string()));
                    Ok(None)
                },
            )
            .expect("N03: rewrite claim token");
    }

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct SnapshotEntry {
        pub kind: String,
        pub len: u64,
        pub bytes: Vec<u8>,
    }

    pub fn snapshot(root: &std::path::Path) -> Vec<(String, SnapshotEntry)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let mut entries = std::fs::read_dir(&dir)
                .expect("read data dir")
                .collect::<Result<Vec<_>, _>>()
                .expect("dir entries");
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .expect("relative path")
                    .to_string_lossy()
                    .into_owned();
                let file_type = entry.file_type().expect("entry type");
                if file_type.is_dir() {
                    stack.push(path.clone());
                }
                // The file-store sqlite database can checkpoint in the
                // background (wal/shm/journal); compare only stable entries.
                if rel.ends_with("-wal") || rel.ends_with("-shm") || rel.ends_with("-journal") {
                    continue;
                }
                let meta = std::fs::symlink_metadata(&path).expect("entry metadata");
                let kind = if file_type.is_dir() {
                    "dir"
                } else if file_type.is_file() {
                    "file"
                } else if file_type.is_symlink() {
                    "symlink"
                } else {
                    "other"
                };
                out.push((
                    rel,
                    SnapshotEntry {
                        kind: kind.to_string(),
                        len: meta.len(),
                        bytes: if file_type.is_file() && meta.len() < 1_048_576 {
                            // Skip the sqlite database body itself: page layout
                            // and freelist bytes can differ without a logical
                            // store write. Logical writes are proven by the
                            // claim version and pass-count assertions.
                            if path
                                .extension()
                                .is_some_and(|ext| ext == "db" || ext == "sqlite")
                            {
                                Vec::new()
                            } else {
                                std::fs::read(&path).expect("read file")
                            }
                        } else {
                            Vec::new()
                        },
                    },
                ));
            }
        }
        out.sort();
        out
    }

    const IF_DUE_PROJECT: &str = "project_0123456789abcdef0123456789abcdea";

    pub fn if_due_project_record() -> wefton_feature_ports::projects::ProjectRecord {
        wefton_feature_ports::projects::ProjectRecord {
            id: IF_DUE_PROJECT.to_string(),
            name: "n03".to_string(),
            repo: None,
            policy: JsonValue::Null,
            created_at: fixed_base(),
        }
    }

    pub fn seed_if_due_project(fx: &Fixture) {
        use wefton_state_ports::store::StatePorts;
        let retention = std::collections::BTreeMap::from([
            (
                "run_log_days".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(14)),
            ),
            (
                "temp_days".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(7)),
            ),
            (
                "reports_days".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(90)),
            ),
            (
                "reports_max_mb".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(200)),
            ),
            (
                "review_copies_retained_days".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(14)),
            ),
            (
                "review_copies_retained_max_mb".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(2048)),
            ),
        ]);
        let policy = JsonValue::Object(
            [(
                "limits".to_string(),
                JsonValue::Object(
                    [
                        ("retention".to_string(), JsonValue::Object(retention)),
                        (
                            "maintenance".to_string(),
                            JsonValue::Object(
                                [(
                                    "interval_hours".to_string(),
                                    JsonValue::Number(
                                        wefton_foundation::core_error::JsonNumber::Unsigned(6),
                                    ),
                                )]
                                .into_iter()
                                .collect(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            )]
            .into_iter()
            .collect(),
        );
        let _ = fx.state.store().insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: IF_DUE_PROJECT.to_string(),
                fields: [
                    ("name".to_string(), JsonValue::String("n03".to_string())),
                    (
                        "createdAt".to_string(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".to_string()),
                    ),
                    ("policy".to_string(), policy),
                ]
                .into_iter()
                .collect(),
            },
        );
    }

    pub fn if_due_context(fx: &Fixture) -> wefton_feature_ports::commands::GlobalContext {
        wefton_feature_ports::commands::GlobalContext {
            data_dir: fx.root.clone(),
            data_source: "flag".to_string(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".to_string(),
        }
    }

    pub fn run_if_due_json(
        fx: &Fixture,
        project: &str,
    ) -> (i32, serde_json::Value, serde_json::Value) {
        let argv: Vec<String> = [
            "maintenance",
            "--if-due",
            "--project",
            project,
            "--actor",
            "human:operator",
            "--json",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let context = if_due_context(fx);
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &context, &mut out)
            .expect("N03: maintenance --if-due runs");
        let text = String::from_utf8(out).expect("N03: if-due output is utf8");
        let mut lines = text.lines();
        let first: serde_json::Value =
            serde_json::from_str(lines.next().expect("N03: per-project line"))
                .expect("N03: per-project json");
        let second: serde_json::Value =
            serde_json::from_str(lines.next().expect("N03: host line")).expect("N03: host json");
        (wefton_cli::cli_output::exit_code(code), first, second)
    }

    pub fn run_if_due_raw(root: &std::path::Path) -> (i32, Vec<u8>) {
        let argv: Vec<String> = [
            "maintenance",
            "--if-due",
            "--project",
            IF_DUE_PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: root.to_path_buf(),
            data_source: "flag".to_string(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".to_string(),
        };
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &context, &mut out)
            .expect("N03: if-due runs");
        (wefton_cli::cli_output::exit_code(code), out)
    }

    pub fn host_outcome_of(text: &[u8]) -> String {
        let text = String::from_utf8(text.to_vec()).expect("N03: utf8");
        let mut lines = text.lines();
        let _per_project = lines.next().expect("N03: per-project line");
        let host: serde_json::Value = serde_json::from_str(
            lines
                .next()
                .expect("N03 n03_two_starts_one_worker: host line"),
        )
        .expect("N03: host json");
        host.get("hostOutcome")
            .and_then(serde_json::Value::as_str)
            .expect("N03: hostOutcome")
            .to_string()
    }

    pub fn host_reason_of(text: &[u8]) -> String {
        let text = String::from_utf8(text.to_vec()).expect("N03: utf8");
        let mut lines = text.lines();
        let _per_project = lines.next().expect("N03: per-project line");
        let host: serde_json::Value = serde_json::from_str(
            lines
                .next()
                .expect("N03 n03_two_starts_one_worker: host line"),
        )
        .expect("N03: host json");
        host.get("hostReason")
            .and_then(serde_json::Value::as_str)
            .expect("N03: hostReason")
            .to_string()
    }

    pub fn claim_released(fx: &Fixture) -> bool {
        use wefton_state_ports::store::StatePorts;
        let record = fx
            .state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                &claim_id_for(&fx.root),
            )
            .expect("N03: read claim")
            .expect("N03: claim exists");
        record.fields.get("token") == Some(&JsonValue::String(String::new()))
    }

    /// One more start on the same data dir after a verdict: a window that a
    /// recorded pass closed stays closed (`not_due`), and a window that a
    /// deferral left open runs its pass now (`started`). Either way exactly
    /// one pass is recorded for the window and no claim is held afterwards.
    pub fn assert_follow_up(fx: &Fixture, expected: &str) {
        let (code, out) = run_if_due_raw(&fx.root);
        let text = String::from_utf8_lossy(&out).into_owned();
        assert_eq!(
            (code, host_outcome_of(&out)),
            (0, expected.to_string()),
            "N03 n03_two_starts_one_worker: follow-up start\noutput:\n{text}"
        );
        assert_eq!(
            host_pass_count(fx),
            1,
            "N03 n03_two_starts_one_worker: one pass for the window after the follow-up"
        );
        assert!(
            claim_released(fx),
            "N03 n03_two_starts_one_worker: no worker holds the claim after the follow-up"
        );
    }

    #[test]
    fn n03_two_starts_one_worker() {
        // The winner's worker is joined before its start returns, so a loser
        // that arrives after the winner finished is correctly NotDue rather
        // than AlreadyRunning. Both racers therefore leave a barrier together
        // so their takes genuinely overlap; a missed window ({started,
        // not_due}) retries on a fresh data dir. A deferred paired with
        // already_running or started is a verdict too when the worker deferred
        // to the sibling's per-project pass (see below); any other pair (two
        // Started, an error, a startup_failed) fails immediately as a real
        // serialization bug.
        // Misses dominate on a fast machine (the winner can finish its whole
        // worker before the loser arrives), so the retry budget is generous:
        // only verdict pairs end the test, never a miss count.
        for attempt in 0..200 {
            let fx = setup("n03_two_starts_one_worker");
            seed_if_due_project(&fx);
            // Host due: idle baseline 7h old, so both parallel callers race for one claim.
            let now = SystemTime::now();
            let old = now - std::time::Duration::from_secs(7 * 3_600);
            seed_idle_claim(&fx, &fx.root, old);
            let barrier = std::sync::Barrier::new(2);
            let (first_code, first_out, second_code, second_out) = std::thread::scope(|scope| {
                let first = std::thread::Builder::new()
                    .name("n03-first-if-due".to_string())
                    .spawn_scoped(scope, || {
                        barrier.wait();
                        run_if_due_raw(&fx.root)
                    })
                    .expect("N03 n03_two_starts_one_worker: spawn first");
                let second = std::thread::Builder::new()
                    .name("n03-second-if-due".to_string())
                    .spawn_scoped(scope, || {
                        barrier.wait();
                        run_if_due_raw(&fx.root)
                    })
                    .expect("N03 n03_two_starts_one_worker: spawn second");
                let (first_code, first_out) = first.join().expect("N03: first joins");
                let (second_code, second_out) = second.join().expect("N03: second joins");
                (first_code, first_out, second_code, second_out)
            });
            let first_text = String::from_utf8_lossy(&first_out).into_owned();
            let second_text = String::from_utf8_lossy(&second_out).into_owned();
            assert_eq!(
                first_code, 0,
                "N03 n03_two_starts_one_worker: first exits 0\nfirst output:\n{first_text}\nsecond output:\n{second_text}"
            );
            assert_eq!(
                second_code, 0,
                "N03 n03_two_starts_one_worker: second exits 0\nfirst output:\n{first_text}\nsecond output:\n{second_text}"
            );
            let first_outcome = host_outcome_of(&first_out);
            let second_outcome = host_outcome_of(&second_out);
            // Captured output: the harness prints it on failure, so a future
            // flake carries every attempt's pair (not just the failing one).
            println!(
                "N03 n03_two_starts_one_worker attempt {attempt}: first={first_outcome} second={second_outcome}"
            );
            let mut outcomes = [first_outcome.clone(), second_outcome.clone()];
            outcomes.sort();
            if outcomes == ["not_due".to_string(), "started".to_string()] {
                // Serialized after the winner finished: a missed window, not a
                // verdict. Retry fresh.
                continue;
            }
            if outcomes == ["already_running".to_string(), "started".to_string()] {
                assert_eq!(
                    host_pass_count(&fx),
                    1,
                    "N03 n03_two_starts_one_worker: one pass recorded"
                );
                assert_follow_up(&fx, "not_due");
                return;
            }
            // Sorted pairs ("already_running" < "deferred" < "started"): the
            // two documented deferral pairs are [already_running, deferred]
            // and [deferred, started]. Anchoring on outcomes[1] alone can
            // never see the sequential order, which sorts deferred first.
            if outcomes == ["already_running".to_string(), "deferred".to_string()]
                || outcomes == ["deferred".to_string(), "started".to_string()]
            {
                // Documented deferral, not a double start and not a failure:
                // the deferred side won the claim and ran exactly one
                // worker, whose Data step deferred to a live per-project
                // pass holding maintenance.lock (zero-timeout try). Two
                // orders are legitimate. With {already_running, deferred}
                // the loser saw the live claim and started none: no pass is
                // recorded, the claim is released, and the window stays due
                // so the next tick retries. With {started, deferred} the
                // deferred worker released first and the late sibling then
                // took the free due claim and completed: the workers never
                // overlapped, and exactly one pass is recorded. The deferred
                // outcome carries the reason and the still-open window's due
                // edge as the retry time.
                let (failing_out, failing_raw) = if first_outcome == "deferred" {
                    (first_outcome.clone(), &first_out)
                } else {
                    (second_outcome.clone(), &second_out)
                };
                let _ = failing_out;
                let failing_reason = host_reason_of(failing_raw);
                assert_eq!(
                    failing_reason, "maintenance_running",
                    "N03 n03_two_starts_one_worker: deferral is the documented lock deferral\nfirst output:\n{first_text}\nsecond output:\n{second_text}"
                );
                let failing_json: serde_json::Value = {
                    let text = String::from_utf8(failing_raw.clone())
                        .expect("N03: deferred output is utf8");
                    let mut lines = text.lines();
                    let _per_project = lines.next().expect("N03: per-project line");
                    serde_json::from_str(lines.next().expect("N03: deferred host line"))
                        .expect("N03: deferred host json")
                };
                let retry_at = failing_json
                    .get("hostRetryAt")
                    .and_then(serde_json::Value::as_u64)
                    .expect("N03: deferred outcome carries hostRetryAt");
                let now_epoch = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .expect("N03: wall clock after epoch")
                    .as_secs();
                assert!(
                    retry_at > 0 && retry_at <= now_epoch + 60,
                    "N03 n03_two_starts_one_worker: retry time is a real epoch, never in the future (window stays open)"
                );
                // The sequential order ([deferred, started]) recorded its one
                // pass and closed the window; the live-claim order
                // ([already_running, deferred]) recorded none and stays due.
                let sequential = outcomes.iter().any(|outcome| outcome == "started");
                assert_eq!(
                    host_pass_count(&fx),
                    if sequential { 1 } else { 0 },
                    "N03 n03_two_starts_one_worker: deferred run records its pass exactly once"
                );
                assert!(
                    claim_released(&fx),
                    "N03 n03_two_starts_one_worker: no worker holds the claim afterwards"
                );
                // The window must stay due after a deferral with no pass, and
                // must close after the one pass of the sequential order.
                assert_follow_up(&fx, if sequential { "not_due" } else { "started" });
                return;
            }
            assert_eq!(
                outcomes,
                ["already_running".to_string(), "started".to_string()],
                "N03 n03_two_starts_one_worker: exactly one worker runs\nfirst_code={first_code} first_outcome={first_outcome} first output:\n{first_text}\nsecond_code={second_code} second_outcome={second_outcome} second output:\n{second_text}"
            );
        }
        panic!("N03 n03_two_starts_one_worker: no overlap observed in 200 attempts");
    }

    fn run_if_due_text(fx: &Fixture) -> (i32, String, String) {
        let argv: Vec<String> = [
            "maintenance",
            "--if-due",
            "--project",
            IF_DUE_PROJECT,
            "--actor",
            "human:operator",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let context = if_due_context(fx);
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &context, &mut out)
            .expect("N03: if-due text runs");
        let text = String::from_utf8(out).expect("N03: if-due text is utf8");
        let mut lines = text.lines();
        let project = lines.next().expect("N03: per-project line").to_string();
        let host = lines.next().expect("N03: host line").to_string();
        (wefton_cli::cli_output::exit_code(code), project, host)
    }

    #[test]
    fn n03_deferred_command_reports_reason_retry_and_status() {
        // One command, two answers that agree: while another run holds
        // maintenance.lock the per-project line says already_running and
        // the host line says deferred with the reason and the retry time,
        // in JSON and in text (English then 繁體中文, no internal ids).
        let fx = setup("n03_deferred_command_reports");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        // Another run holds maintenance.lock on its own thread: same-thread
        // locking would trip the file-store reentrancy guard instead of the
        // zero-timeout contention path a real second run hits.
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let held_path = fx.root.join("maintenance.lock");
        let holder_store = fx.state.clone();
        std::thread::scope(|scope| {
            let holder_barrier = barrier.clone();
            scope.spawn(move || {
                use wefton_state_ports::store::StatePorts;
                let _guard = holder_store
                    .store()
                    .acquire_file_lock(
                        &held_path,
                        &wefton_state_ports::store::default_lock_options(),
                    )
                    .expect("N03: hold maintenance lock");
                holder_barrier.wait();
                holder_barrier.wait();
            });
            barrier.wait();
            let (code, project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
            assert_eq!(code, 0, "N03: a deferred run still exits 0");
            assert_eq!(
                project.get("outcome").and_then(|value| value.as_str()),
                Some("already_running"),
                "N03: the same command answers already_running for the held project pass"
            );
            assert_eq!(
                host.get("hostOutcome").and_then(|value| value.as_str()),
                Some("deferred"),
                "N03: the host outcome is deferred, not startup_failed"
            );
            assert_eq!(
                host.get("hostReason").and_then(|value| value.as_str()),
                Some("maintenance_running"),
                "N03: the deferred outcome carries its reason"
            );
            let retry_at = host
                .get("hostRetryAt")
                .and_then(|value| value.as_u64())
                .expect("N03: the deferred outcome carries its retry time");
            let now_epoch = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("N03: wall clock after epoch")
                .as_secs();
            assert!(
                retry_at > 0 && retry_at <= now_epoch + 60,
                "N03: the retry time is a real epoch, never in the future"
            );
            let en = host
                .get("hostMessage")
                .and_then(|value| value.as_str())
                .expect("N03: host message");
            let zh = host
                .get("hostMessageZhTw")
                .and_then(|value| value.as_str())
                .expect("N03: host zh-TW message");
            assert!(
                en.contains("maintenance deferred"),
                "N03: JSON message names the deferral: {en}"
            );
            assert!(
                zh.contains("維護"),
                "N03: JSON zh-TW message carries CJK text: {zh}"
            );
            let (text_code, project_line, host_line) = run_if_due_text(&fx);
            assert_eq!(text_code, 0, "N03: text mode exits 0");
            assert!(
                project_line.contains("already running") && project_line.contains("維護"),
                "N03: text per-project line agrees (already_running): {project_line}"
            );
            assert!(
                host_line.starts_with("host retention deferred: "),
                "N03: text host line names the deferred outcome: {host_line}"
            );
            assert!(
                host_line.contains(en) && host_line.contains(zh),
                "N03: text and JSON share the same human lines"
            );
            assert!(
                host_line.contains(&format!("(retryAt {retry_at})")),
                "N03: text carries the retry time: {host_line}"
            );
            let root = fx.root.to_string_lossy().into_owned();
            assert!(
                !host_line.contains(&root),
                "N03: text carries no data-dir path"
            );
            assert!(
                !host_line.contains(&claim_id_for(&fx.root)),
                "N03: text carries no claim id"
            );
            assert_eq!(
                host_pass_count(&fx),
                0,
                "N03: a deferred run records no pass"
            );
            barrier.wait();
        });
    }

    #[test]
    fn n03_prior_failure_visible_in_later_if_due() {
        // A real failure stays visible in later status until a pass clears
        // it: the failing tick names its own failure, and once the cause
        // is gone the next (non-passing) ticks show the recorded failure
        // alongside their own outcome, in JSON and in text (English then
        // 繁體中文, no internal ids).
        let fx = setup("n03_prior_failure_visible");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: a failed run still exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the failing tick reports its own failure"
        );
        assert_eq!(
            host.get("hostReason").and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: the failing tick carries its reason"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: a failed tick needs no recorded duplicate"
        );
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no pass clears the record"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: later JSON status shows the recorded failure"
        );
        let recorded_at = host
            .get("hostLastFailureAt")
            .and_then(|value| value.as_u64())
            .expect("N03: the recorded failure carries its time");
        let now_epoch = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("N03: wall clock after epoch")
            .as_secs();
        assert!(
            recorded_at > 0 && recorded_at <= now_epoch + 60,
            "N03: the record time is a real epoch, never in the future"
        );
        let en = host
            .get("hostLastFailureMessage")
            .and_then(|value| value.as_str())
            .expect("N03: failure message");
        let zh = host
            .get("hostLastFailureMessageZhTw")
            .and_then(|value| value.as_str())
            .expect("N03: failure zh-TW message");
        assert!(
            en.contains("claim corrupt"),
            "N03: JSON message names the failure: {en}"
        );
        assert!(
            zh.contains("聲明已損毀"),
            "N03: JSON zh-TW message carries CJK text: {zh}"
        );
        let argv: Vec<String> = [
            "maintenance",
            "--if-due",
            "--project",
            IF_DUE_PROJECT,
            "--actor",
            "human:operator",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let context = if_due_context(&fx);
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &context, &mut out)
            .expect("N03: if-due text runs");
        assert_eq!(
            wefton_cli::cli_output::exit_code(code),
            0,
            "N03: text mode exits 0"
        );
        let text = String::from_utf8(out).expect("N03: if-due text is utf8");
        let failure_line = text
            .lines()
            .find(|line| line.starts_with("host retention last failure: "))
            .expect("N03: later text status shows the recorded failure")
            .to_string();
        assert!(
            failure_line.contains(en) && failure_line.contains(zh),
            "N03: text and JSON share the same human lines: {failure_line}"
        );
        assert!(
            failure_line.contains(&format!("(at {recorded_at})")),
            "N03: text carries the record time: {failure_line}"
        );
        assert!(
            !failure_line.contains("host_retention_claim_corrupt"),
            "N03: reason codes stay in JSON, not text: {failure_line}"
        );
    }

    #[test]
    fn n03_recorded_failure_visible_in_runner_status() {
        // A host-retention failure recorded by a maintenance tick is visible
        // in runner status afterwards, in JSON and in text (English then
        // 繁體中文, no internal ids).
        let fx = setup("n03_failure_in_runner_status");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        let run_status = |json: bool| {
            let mut args = vec![
                "runner".to_string(),
                "status".to_string(),
                "--project".to_string(),
                IF_DUE_PROJECT.to_string(),
                "--actor".to_string(),
                "human:operator".to_string(),
            ];
            if json {
                args.push("--json".to_string());
            }
            let context = if_due_context(&fx);
            let mut out = Vec::new();
            let code = wefton::runner_command::runner(&args, &context, &mut out)
                .expect("N03: runner status runs");
            assert_eq!(
                wefton_cli::cli_output::exit_code(code),
                0,
                "N03: runner status exits 0"
            );
            String::from_utf8(out).expect("N03: runner status is utf8")
        };
        let json_text = run_status(true);
        let status: serde_json::Value =
            serde_json::from_str(&json_text).expect("N03: runner status json parses");
        let failure = status
            .get("hostMaintenanceLastFailure")
            .expect("N03: runner status carries the recorded failure");
        assert_eq!(
            failure.get("reason").and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON shows the recorded reason"
        );
        let en = failure
            .get("message")
            .and_then(|value| value.as_str())
            .expect("N03: failure message");
        let zh = failure
            .get("messageZhTw")
            .and_then(|value| value.as_str())
            .expect("N03: failure zh-TW message");
        assert!(
            en.contains("claim corrupt"),
            "N03: JSON message names the failure: {en}"
        );
        assert!(
            zh.contains("聲明已損毀"),
            "N03: JSON zh-TW message carries CJK text: {zh}"
        );
        assert!(
            failure
                .get("atMs")
                .and_then(|value| value.as_u64())
                .is_some_and(|at| at > 0),
            "N03: the recorded failure carries its time"
        );
        let text = run_status(false);
        let failure_line = text
            .lines()
            .find(|line| line.starts_with("host retention last failure: "))
            .expect("N03: runner status text shows the recorded failure")
            .to_string();
        assert!(
            failure_line.contains(en) && failure_line.contains(zh),
            "N03: text and JSON share the same human lines: {failure_line}"
        );
        assert!(
            !failure_line.contains("host_retention_claim_corrupt"),
            "N03: reason codes stay in JSON, not text: {failure_line}"
        );
    }

    pub fn run_if_due_text_full(fx: &Fixture) -> String {
        let argv: Vec<String> = [
            "maintenance",
            "--if-due",
            "--project",
            IF_DUE_PROJECT,
            "--actor",
            "human:operator",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let context = if_due_context(fx);
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &context, &mut out)
            .expect("N03: if-due text runs");
        assert_eq!(
            wefton_cli::cli_output::exit_code(code),
            0,
            "N03: text mode exits 0"
        );
        String::from_utf8(out).expect("N03: if-due text is utf8")
    }

    pub fn delete_status_record(fx: &Fixture, host_root: &std::path::Path) {
        use wefton_state_ports::store::StatePorts;
        let id = claim_id_for(host_root);
        let record = fx
            .state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                &id,
            )
            .expect("N03: read status record")
            .expect("N03: a status record exists to remove");
        fx.state
            .store()
            .delete(
                wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                &id,
                Some(record.version),
            )
            .expect("N03: remove status record");
    }

    pub fn run_runner_status(fx: &Fixture, json: bool) -> String {
        let mut args = vec![
            "runner".to_string(),
            "status".to_string(),
            "--project".to_string(),
            IF_DUE_PROJECT.to_string(),
            "--actor".to_string(),
            "human:operator".to_string(),
        ];
        if json {
            args.push("--json".to_string());
        }
        let context = if_due_context(fx);
        let mut out = Vec::new();
        let code = wefton::runner_command::runner(&args, &context, &mut out)
            .expect("N03: runner status runs");
        assert_eq!(
            wefton_cli::cli_output::exit_code(code),
            0,
            "N03: runner status exits 0"
        );
        String::from_utf8(out).expect("N03: runner status is utf8")
    }

    #[test]
    fn n03_buried_failure_visible_in_both_surfaces() {
        // A recorded failure stays visible no matter how deep the audit log
        // grows: after more than LAST_PASS_SCAN_MAX unrelated records bury
        // the failure event past the fallback window, both surfaces still
        // show it from the durable record, in JSON and in text.
        let fx = setup("n03_buried_failure_visible");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        append_noise(
            &fx,
            wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX + 8,
        );
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no pass clears the record"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: later JSON status shows the buried failure from the record"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: a readable record is not unknown"
        );
        let text = run_if_due_text_full(&fx);
        assert!(
            text.lines()
                .any(|line| line.starts_with("host retention last failure: ")),
            "N03: later text status shows the buried failure"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON shows the buried failure"
        );
        let text = run_runner_status(&fx, false);
        assert!(
            text.lines()
                .any(|line| line.starts_with("host retention last failure: ")),
            "N03: runner status text shows the buried failure"
        );
    }

    #[test]
    fn n03_later_pass_clears_recorded_failure() {
        // A later successful pass of the same job clears the recorded
        // failure: both surfaces stop showing it, the status record is
        // gone, and the clear is audited.
        let fx = setup("n03_pass_clears_failure");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: checkpoint: the recorded failure shows before the pass"
        );
        set_claim_token(&fx, &fx.root, "");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the window runs once the claim is repaired"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: the pass clears the failure from later --if-due"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: a cleared history is not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: the pass clears the failure from runner status"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: a cleared history is not unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: a clear is a record, never a deletion");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the status record itself is cleared"
            );
        }
        {
            use wefton_foundation::core_error::JsonValue;
            use wefton_state_ports::store::StatePorts;
            let scope = fx.root.to_string_lossy().into_owned();
            let cleared: Vec<String> = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| {
                    record.action == "maintenance.host_failure_cleared"
                        && matches!(&record.scope, JsonValue::String(record_scope) if record_scope == &scope)
                })
                .filter_map(|record| match &record.data {
                    JsonValue::Object(data) => match data.get("reason") {
                        Some(JsonValue::String(reason)) => Some(reason.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            assert_eq!(
                cleared,
                vec!["host_retention_claim_corrupt".to_string()],
                "N03: the clear is audited once with the reason"
            );
        }
    }

    #[test]
    fn n03_unparseable_status_gives_unknown() {
        // An unusable status record never reads as fine: both surfaces mark
        // the history unknown and show no failure — without the record
        // there is no status, and the audit is never consulted.
        let fx = setup("n03_unparseable_status_unknown");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let id = claim_id_for(&fx.root);
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &id,
                )
                .expect("N03: read status record")
                .expect("N03: the status record exists");
            fx.state
                .store()
                .update(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &id,
                    Some(record.version),
                    &mut |draft| {
                        draft.fields.insert(
                            "reason".to_string(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                7,
                            )),
                        );
                        Ok(None)
                    },
                )
                .expect("N03: break the status record");
        }
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no pass clears the record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure without a readable record"
        );
        assert_eq!(
            host.get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: --if-due JSON marks the history explicitly unknown"
        );
        let text = run_if_due_text_full(&fx);
        assert!(
            !text
                .lines()
                .any(|line| line.starts_with("host retention last failure: ")),
            "N03: --if-due text shows no failure without a readable record"
        );
        assert!(
            text.lines().any(
                |line| line.starts_with("host retention history incomplete: ")
                    && line.contains("unknown")
                    && line.contains("未知")
            ),
            "N03: --if-due text marks the history unknown in both languages"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure without a readable record"
        );
        assert_eq!(
            status
                .get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: runner status JSON marks the history explicitly unknown"
        );
        let text = run_runner_status(&fx, false);
        assert!(
            !text
                .lines()
                .any(|line| line.starts_with("host retention last failure: ")),
            "N03: runner status text shows no failure without a readable record"
        );
        assert!(
            text.lines().any(
                |line| line.starts_with("host retention history incomplete: ")
                    && line.contains("unknown")
                    && line.contains("未知")
            ),
            "N03: runner status text marks the history unknown in both languages"
        );

        set_claim_last_pass(&fx, &fx.root, old);
        let (code, _, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0);
        assert_eq!(host["hostOutcome"], "started");
        assert!(host.get("hostFailureHistory").is_none(), "{host}");
    }

    #[test]
    fn n03_absent_record_unknown_until_first_failure() {
        // Absent means unknown: a failure recorded and then removed (the
        // upgrade state) reads as unknown on both surfaces — never as the
        // old failure, never as clear — until the next failure writes a
        // fresh record. The audit history is never consulted.
        let fx = setup("n03_absent_unknown_until_failure");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        delete_status_record(&fx, &fx.root);
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no outcome writes a record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure without a record"
        );
        assert_eq!(
            host.get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: --if-due JSON marks the absent record unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure without a record"
        );
        assert_eq!(
            status
                .get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: runner status JSON marks the absent record unknown"
        );
        // The next failure writes a fresh record starting the counter.
        set_claim_token(&fx, &fx.root, "bogus");
        set_claim_last_pass(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the second failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the second tick fails on its corrupt claim"
        );
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the third run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no outcome overwrites"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON shows the newly recorded failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the fresh failure is definite, not unknown"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure writes a fresh record");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the fresh record is failed"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the fresh record starts the counter at 1"
            );
        }
    }

    #[test]
    fn n03_absent_record_unknown_until_first_pass() {
        // A full audit history of passes with no status record still reads
        // as unknown: audit events never create status. The next live pass
        // writes the cleared record and both surfaces read clear.
        let fx = setup("n03_absent_unknown_until_pass");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        delete_status_record(&fx, &fx.root);
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window is not due, so no new pass writes a record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure without a record"
        );
        assert_eq!(
            host.get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: --if-due JSON marks the absent record unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure without a record"
        );
        assert_eq!(
            status
                .get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: runner status JSON marks the absent record unknown"
        );
        set_claim_last_pass(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the second pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the pass"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the pass writes its clear");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the fresh record is cleared"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the fresh record starts the counter at 1"
            );
        }
    }

    #[test]
    fn n03_status_reads_never_write() {
        // Status reads never write: neither an absent record nor a present
        // one gains a record, a field change, or an audit entry from any
        // surface read. There is no migration or fold-back left that could
        // race a concurrent failure.
        let fx = setup("n03_status_reads_never_write");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, _host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        delete_status_record(&fx, &fx.root);
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        {
            use wefton_state_ports::store::StatePorts;
            let audit_before = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action.starts_with("maintenance.host"))
                .count();
            let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
            assert_eq!(code, 0, "N03: the follow-up run exits 0");
            assert_eq!(
                host.get("hostFailureHistory")
                    .and_then(|value| value.as_str()),
                Some("unknown"),
                "N03: --if-due JSON marks the absent record unknown"
            );
            let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
                .expect("N03: runner status json parses");
            assert_eq!(
                status
                    .get("hostFailureHistory")
                    .and_then(|value| value.as_str()),
                Some("unknown"),
                "N03: runner status JSON marks the absent record unknown"
            );
            let audit_after = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action.starts_with("maintenance.host"))
                .count();
            assert_eq!(
                audit_after, audit_before,
                "N03: unknown reads audit nothing"
            );
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record");
            assert!(record.is_none(), "N03: unknown reads create no record");
        }
        // And with a present record: the row and the log are identical
        // before and after both surfaces read it.
        set_claim_token(&fx, &fx.root, "bogus");
        set_claim_last_pass(&fx, &fx.root, old);
        let (code, _project, _host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the second failing tick exits 0");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        {
            use wefton_state_ports::store::StatePorts;
            let before = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure record exists");
            let audit_before = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action.starts_with("maintenance.host"))
                .count();
            let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
            assert_eq!(code, 0, "N03: the follow-up run exits 0");
            assert_eq!(
                host.get("hostLastFailureReason")
                    .and_then(|value| value.as_str()),
                Some("host_retention_claim_corrupt"),
                "N03: --if-due JSON shows the recorded failure"
            );
            let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
                .expect("N03: runner status json parses");
            assert_eq!(
                status
                    .get("hostMaintenanceLastFailure")
                    .and_then(|value| value.get("reason"))
                    .and_then(|value| value.as_str()),
                Some("host_retention_claim_corrupt"),
                "N03: runner status JSON shows the recorded failure"
            );
            let after = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure record still exists");
            assert_eq!(
                after.version, before.version,
                "N03: failed reads bump no version"
            );
            assert_eq!(
                after.fields, before.fields,
                "N03: failed reads change no field"
            );
            let audit_after = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action.starts_with("maintenance.host"))
                .count();
            assert_eq!(audit_after, audit_before, "N03: failed reads audit nothing");
        }
    }

    #[test]
    fn n03_incomplete_history_without_record_is_unknown() {
        // An incomplete audit history (the cap reached before the start of
        // history) with no status record reads as unknown on both
        // surfaces: a failure may hide below the window, so nothing may
        // read as clear — and the unknown state writes nothing.
        let fx = setup("n03_incomplete_history_unknown");
        seed_if_due_project(&fx);
        append_noise(
            &fx,
            wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX + 8,
        );
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("initialized"),
            "N03: the first run only writes the baseline"
        );
        assert_eq!(
            host.get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: --if-due JSON marks the incomplete history unknown"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure without evidence"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "N03: runner status JSON marks the incomplete history unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record");
            assert!(record.is_none(), "N03: the unknown state writes no record");
        }
    }

    #[test]
    fn n03_inflight_tick_failure_survives_concurrent_migration() {
        // The reviewer's race: a tick starts (request time T0), a status
        // read migrates the empty history while the tick is in flight, then
        // the tick fails. The failure is recorded with its own event time —
        // never dropped because the migration clear is newer than the
        // tick's start — and both surfaces show it, in JSON and in text.
        let fx = setup("n03_inflight_failure_survives");
        seed_if_due_project(&fx);
        let tick_start = SystemTime::now() - std::time::Duration::from_secs(60);
        let old = tick_start - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        // Status migrates the empty, complete history while the tick runs.
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: checkpoint: no failure is recorded yet"
        );
        // The in-flight tick now fails with its original start time, via
        // the production tick entry point (the corrupt claim fails before
        // any worker spawn, so the outcome is deterministic).
        let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
        let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
        let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
        let agents = EmptyAgents;
        let lease = wefton::store_lease::open_store_lease_service(&fx.root);
        let probe = wefton::store_lease::native_owner_probe();
        let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
            data_dir: fx.root.clone(),
            project: if_due_project_record(),
            host_root: fx.root.clone(),
            engine: None,
            now: tick_start,
        };
        let mut warns = Vec::new();
        let error = wefton_maintenance::ops_schedule::start_host_retention_if_due(
            state.as_ref(),
            process.as_ref(),
            &engine,
            &agents,
            &lease,
            probe.as_ref(),
            &request,
            &mut |line| warns.push(line.to_string()),
        )
        .expect_err("N03: the in-flight tick fails on its corrupt claim");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "host_retention_claim_corrupt".to_string()
            )),
            "N03: the tick keeps its stable reason"
        );
        assert_eq!(host_failure_count(&fx), 1, "N03: the failure is audited");
        assert!(warns.is_empty(), "N03: the recorded failure warns nothing");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no pass writes a record"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON shows the in-flight failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let text = run_if_due_text_full(&fx);
        assert!(
            text.lines()
                .any(|line| line.starts_with("host retention last failure: ")),
            "N03: --if-due text shows the in-flight failure"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON shows the in-flight failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let text = run_runner_status(&fx, false);
        assert!(
            text.lines()
                .any(|line| line.starts_with("host retention last failure: ")),
            "N03: runner status text shows the in-flight failure"
        );
    }

    #[test]
    fn n03_audit_only_failure_never_overrides_cleared_record() {
        // A failure audit event with no status update behind it (the
        // post-state of a lost durable write on an older design) never
        // overrides the cleared record: both surfaces stay clear, the
        // record is untouched, and no migration entry is audited.
        let fx = setup("n03_audit_failure_over_clear");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        append_host_failure_event(&fx, &fx.root, "host_retention_claim_corrupt");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window is not due, so nothing writes a record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure for the audit-only event"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure for the audit-only event"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: runner status is clear, not unknown"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the cleared record is untouched");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the record stays cleared"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the read moves no counter"
            );
            let migrated = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_migrated")
                .count();
            assert_eq!(migrated, 0, "N03: no migration is ever audited");
        }
    }

    #[test]
    fn n03_cleared_record_clear_despite_deep_audit() {
        // A cleared record reads as clear no matter how deep the audit log
        // grows past it: status never consults the tail, so completeness
        // of the history cannot matter. The record itself is untouched.
        let fx = setup("n03_cleared_record_older_than_tail");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        append_noise(
            &fx,
            wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX + 8,
        );
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window is not due, so nothing writes a record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: runner status is clear, not unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the cleared record is untouched");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the clear reads without rewriting the record"
            );
        }
    }

    #[test]
    fn n03_pass_event_without_status_update_never_clears() {
        // A pass audit event with no status update behind it (the post-state
        // of a lost clear write on an older design) never clears the
        // failed record: both surfaces still show the failure, the record
        // is untouched, and no clear is audited. Only a live pass finish
        // clears, through the status update.
        let fx = setup("n03_later_pass_clears_failed");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        append_host_pass_event(&fx, &fx.root, 2);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no live pass writes"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON still shows the failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON still shows the failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failed record is untouched");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the event alone clears nothing"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the read moves no counter"
            );
            let cleared = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_cleared")
                .count();
            assert_eq!(cleared, 0, "N03: the event alone audits no clear");
        }
    }

    #[test]
    fn n03_audit_failure_event_never_overrides_record() {
        // A failure audit event never overrides the status record, whenever
        // it was appended: both surfaces read the cleared record as clear
        // and leave the row untouched.
        let fx = setup("n03_same_millisecond_failure");
        seed_if_due_project(&fx);
        seed_idle_claim(&fx, &fx.root, SystemTime::now());
        let seq = newest_audit_seq(&fx);
        append_host_failure_event(&fx, &fx.root, "host_retention_claim_corrupt");
        write_cleared_record(&fx, &fx.root, SystemTime::now(), seq);
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the window is not due, so nothing writes a record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure for the audit-only event"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure for the audit-only event"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: runner status is clear, not unknown"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the cleared record is untouched");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the record stays cleared"
            );
            assert_eq!(
                record.fields.get("event_seq"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(seq))),
                "N03: the record keeps its sequence"
            );
        }
    }

    #[test]
    fn n03_full_tail_reaching_before_clear_is_clear() {
        // A full tail (at least 1,536 unrelated entries) that reaches
        // before a recent clear, with no newer matching event, reads as
        // clear on both surfaces — completeness compares the tail's oldest
        // sequence against the record's, not the tail length.
        let fx = setup("n03_full_tail_reaching_clear");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        append_noise(
            &fx,
            wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX + 8,
        );
        let seq = newest_audit_seq(&fx);
        write_cleared_record(&fx, &fx.root, SystemTime::now(), seq);
        append_noise(&fx, 8);
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the window is not due, so nothing writes a record"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: runner status is clear, not unknown"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the cleared record is untouched");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the clear reads without rewriting the record"
            );
            assert_eq!(
                record.fields.get("event_seq"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(seq))),
                "N03: the record keeps its sequence"
            );
        }
    }

    #[test]
    fn n03_failed_append_failure_over_clear_shows_failure() {
        // The reviewer's case: a clear at sequence N, then a failure whose
        // audit append really fails (read-only log). The record is written
        // as failed with no sequence borrowed, and both surfaces show the
        // failure — it is never dropped as "not newer than the clear".
        let fx = setup("n03_failed_append_over_clear");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_token(&fx, &fx.root, "bogus");
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, warns) = run_host_tick(&fx, SystemTime::now());
        let error = outcome.expect_err("N03: the tick fails on its corrupt claim");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "host_retention_claim_corrupt".to_string()
            )),
            "N03: the tick keeps its stable reason"
        );
        assert_eq!(host_failure_count(&fx), 0, "N03: no failure event lands");
        assert_eq!(warns.len(), 1, "N03: the lost audit half warns once");
        set_audit_writable(&fx, true);
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON shows the unsequenced failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON shows the unsequenced failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the durable write lands");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the record is failed"
            );
            assert!(
                !record.fields.contains_key("event_seq"),
                "N03: the record borrows no sequence"
            );
            let migrated = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_migrated")
                .count();
            assert_eq!(
                migrated, 0,
                "N03: an unsequenced failure needs no fold-back audit"
            );
        }
    }

    #[test]
    fn n03_failed_append_pass_still_clears_with_recovery() {
        // An unsequenced failure followed by a pass whose own audit append
        // also fails: the pass still clears through its status update (the
        // audit is evidence only), warning once for the lost evidence, and
        // recovery later delivers the pass event. Status stays correct
        // throughout: the failure shows until the pass, clear after.
        let fx = setup("n03_failed_append_pass_skips");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_token(&fx, &fx.root, "bogus");
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let (outcome, warns) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds without its audit"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds without its audit"
        );
        assert_eq!(
            warns
                .iter()
                .filter(|line| line.contains("audit event lost"))
                .count(),
            1,
            "N03: the lost evidence warns once: {warns:?}"
        );
        assert!(
            warns.iter().any(|line| line.contains("will retry")),
            "{warns:?}"
        );
        assert!(
            warns[0].contains("audit event") && warns[0].contains("稽核事件"),
            "N03: the warn names the lost evidence in both languages"
        );
        set_audit_writable(&fx, true);
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status JSON shows clear after the pass"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the clear is definite, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03: the pass without an audit holds its event for recovery"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the pass writes its clear");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the record is cleared without any audit event"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(4))),
                "N03: the clear moves the counter past the failure"
            );
        }
        // Recovery delivers the held pass event; the clear stands.
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the recovery run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the recovery"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            2,
            "N03: recovery delivers the held pass event"
        );
    }

    #[test]
    fn n03_successful_pass_clears_unsequenced_failure() {
        // An unsequenced failure followed by a pass whose audit append
        // succeeds: the pass clears it, both surfaces read clear, and the
        // failed-to-cleared transition is audited with the old reason.
        let fx = setup("n03_fresh_pass_clears_unseq");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_token(&fx, &fx.root, "bogus");
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_audit_writable(&fx, true);
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the second pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the fresh pass"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert!(
            status
                .get("hostMaintenanceLastFailure")
                .is_none_or(|value| value.is_null()),
            "N03: runner status shows no failure after the fresh pass"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: runner status is clear, not unknown"
        );
        {
            use wefton_foundation::core_error::JsonNumber;
            use wefton_state_ports::store::StatePorts;
            let events = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit");
            let pass_events = events
                .iter()
                .filter(|record| {
                    record.action == "maintenance.host_pass"
                        && record.scope == JsonValue::String(fx.root.to_string_lossy().into_owned())
                })
                .count();
            assert_eq!(pass_events, 2, "N03: both passes append their event");
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the fresh pass writes its clear");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the record is cleared"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(4))),
                "N03: the clear moves the counter past the failure"
            );
            assert_eq!(
                record.fields.get("fail_tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
                "N03: the clear preserves the failure's own tick"
            );
            let cleared: Vec<String> = events
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_cleared")
                .filter_map(|record| match &record.data {
                    JsonValue::Object(data) => match data.get("reason") {
                        Some(JsonValue::String(reason)) => Some(reason.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            assert_eq!(
                cleared,
                vec!["host_retention_claim_corrupt".to_string()],
                "N03: the unsequenced-to-cleared transition is audited once"
            );
        }
    }

    #[test]
    fn n03_recovery_audit_read_failure_leaves_status_unchanged() {
        // Recovery that cannot read its dedup evidence reports the
        // evidence-pending condition and continues: the tick does not fail,
        // the status record is byte-identical, the pending marker stays,
        // and no failure is recorded anywhere. The next tick with a
        // readable audit delivers the held event and converges to clear.
        let fx = setup("n03_restored_recovery_pending");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds without its audit"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds without its audit"
        );
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the undelivered pass stays pending"
        );
        let before = {
            use wefton_state_ports::store::StatePorts;
            fx.state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the pass writes its clear")
        };
        set_audit_mode(&fx, 0o000);
        assert_audit_read_fails(&fx);
        let (outcome, warns) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the recovery tick continues past unreadable audit"),
            wefton_maintenance::ops_schedule::RetentionStart::NotDue,
            "N03: the recovery tick continues past unreadable audit"
        );
        assert_eq!(warns.len(), 1, "N03: the pending evidence warns once");
        assert!(
            warns[0].contains("audit event") && warns[0].contains("稽核事件"),
            "N03: the warn names the pending evidence in both languages"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let after = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the cleared record stands");
            assert_eq!(
                after.fields, before.fields,
                "N03: the read failure changes no status field"
            );
        }
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the marker stays for the next tick"
        );
        set_audit_mode(&fx, 0o700);
        set_audit_writable(&fx, true);
        assert_eq!(
            host_failure_count(&fx),
            0,
            "N03: the read failure records no failure event"
        );
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the recovery run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the recovery"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            2,
            "N03: the recovery delivers the held pass event"
        );
        assert!(
            !claim_has_pending(&fx, &fx.root),
            "N03: the delivered pass clears its marker"
        );
    }

    #[test]
    fn n03_old_pass_recovery_never_clears_newer_failure() {
        // Recovery of an old pass after a newer failure does not clear:
        // the old pass started before the failure was recorded, so its
        // pass tick predates the failure tick and both surfaces still
        // show the failure, even though the recovery delivers the old
        // pass event with a fresh sequence.
        let fx = setup("n03_old_recovery_keeps_newer");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds without its audit"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds without its audit"
        );
        set_claim_token(&fx, &fx.root, "bogus");
        let (outcome, warns) = run_host_tick(&fx, SystemTime::now());
        let error = outcome.expect_err("N03: the tick fails on its corrupt claim");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "host_retention_claim_unreadable".to_string()
            )),
            "N03: the tick keeps its stable reason"
        );
        assert_eq!(warns.len(), 1, "N03: the lost audit half warns once");
        set_audit_writable(&fx, true);
        set_claim_token(&fx, &fx.root, "");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the recovery run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the window is not due after the recovery"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_unreadable"),
            "N03: --if-due JSON still shows the newer failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_unreadable"),
            "N03: runner status JSON still shows the newer failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        {
            use wefton_foundation::core_error::JsonNumber;
            use wefton_state_ports::store::StatePorts;
            let claim_id = claim_id_for(&fx.root);
            let claim = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                    &claim_id,
                )
                .expect("N03: read claim")
                .expect("N03: the claim survives");
            assert_eq!(
                claim.fields.get("pass_tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
                "N03: the claim keeps the old pass tick"
            );
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id,
                )
                .expect("N03: read status record")
                .expect("N03: the failure record survives the recovery");
            assert!(
                !record.fields.contains_key("event_seq"),
                "N03: the record is still unsequenced"
            );
            assert_eq!(
                record.fields.get("fail_tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(3))),
                "N03: the failure tick postdates the old pass tick"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(3))),
                "N03: the counter matches the recorded failure"
            );
            let cleared = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_cleared")
                .count();
            assert_eq!(cleared, 0, "N03: the old recovery audits no clear");
            assert_eq!(
                host_pass_count(&fx),
                2,
                "N03: the recovery delivers the old pass event"
            );
        }
    }

    #[test]
    fn n03_stale_pass_event_never_clears_newer_failure() {
        // A pass event delivered late for a pass that started before a
        // recorded failure never shows clear, even though its audit
        // sequence is the newest: passes count only when their pass tick
        // is higher than the record's tick. The failure itself is
        // recorded live; the stale pass event models a concurrent pass
        // that started first and delivered after.
        let fx = setup("n03_stale_pass_event_keeps");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        append_host_pass_event(&fx, &fx.root, 0);
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no live pass writes"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON still shows the newer failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON still shows the newer failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failed record stands");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the stale pass event writes no clear"
            );
        }
    }

    #[test]
    fn n03_pass_events_without_status_update_never_clear() {
        // Pass evidence is only evidence: a tick-newer pass event and a
        // later stale delivery, with no status update behind either, leave
        // the failed record standing on both surfaces. Only a live pass
        // finish clears, through the status update.
        let fx = setup("n03_tick_newer_pass_wins");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        append_host_pass_event(&fx, &fx.root, 5);
        append_host_pass_event(&fx, &fx.root, 0);
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no live pass writes"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON still shows the failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON still shows the failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failed record stands");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the events alone clear nothing"
            );
            let cleared = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_cleared")
                .count();
            assert_eq!(cleared, 0, "N03: the events alone audit no clear");
        }
    }

    #[test]
    fn n03_lease_held_failure_still_recorded_and_kept() {
        // The reviewer's lease interleaving, without threads: a failing
        // tick records through one atomic status update that needs no
        // lease, so the failure is recorded even while another tick holds
        // the host lease (as a worker delivering an old pass would) — and
        // the older pass delivered afterwards never clears it.
        let fx = setup("n03_lease_held_failure_kept");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let lease_service = wefton::store_lease::open_store_lease_service(&fx.root);
        let lease_id = format!("host-retention-{}", claim_id_for(&fx.root));
        let held = lease_service
            .take(&lease_id)
            .expect("N03: hold the host lease");
        let (outcome, warns) = run_host_tick(&fx, SystemTime::now());
        let error = outcome.expect_err("N03: the tick fails on its corrupt claim");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "host_retention_claim_corrupt".to_string()
            )),
            "N03: the tick keeps its stable reason"
        );
        assert!(warns.is_empty(), "N03: the recorded failure warns nothing");
        drop(held);
        {
            use wefton_foundation::core_error::JsonNumber;
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure records without the lease");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the record is failed"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the fresh record starts the counter at 1"
            );
        }
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        append_host_pass_event(&fx, &fx.root, 0);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the repaired window is not due, so no live pass writes"
        );
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON still shows the failure"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON still shows the failure"
        );
        assert!(
            status.get("hostFailureHistory").is_none(),
            "N03: the failure is definite, not unknown"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let cleared = fx
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .expect("N03: read audit")
                .iter()
                .filter(|record| record.action == "maintenance.host_failure_cleared")
                .count();
            assert_eq!(cleared, 0, "N03: the older pass audits no clear");
        }
    }

    /// Status-race hook events: the first status get on the failure
    /// collection reports `Started`, the second (the old design's unlocked
    /// tick allocation) reports `Allocating` and blocks until released,
    /// and the reading thread reports `Done` with what it read.
    enum RaceEvent {
        Started,
        Allocating,
        Done(wefton_maintenance::ops_schedule::HostFailureStatus),
    }

    /// Production store with a counted `get` hook on the host-failure
    /// collection; every other call delegates untouched.
    struct RaceStore<'a> {
        inner: &'a dyn wefton_state_ports::store::StorePort,
        events: std::sync::mpsc::Sender<RaceEvent>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        gets: std::sync::atomic::AtomicUsize,
    }

    impl wefton_state_ports::store::StorePort for RaceStore<'_> {
        fn get(
            &self,
            collection: &str,
            id: &str,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            if collection == wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION {
                match self.gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => {
                        self.events
                            .send(RaceEvent::Started)
                            .expect("N03: race channel open");
                    }
                    1 => {
                        self.events
                            .send(RaceEvent::Allocating)
                            .expect("N03: race channel open");
                        self.release
                            .lock()
                            .expect("N03: race release open")
                            .recv()
                            .expect("N03: race release sent");
                    }
                    _ => {}
                }
            }
            self.inner.get(collection, id)
        }

        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        ) -> Result<
            Vec<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.list(collection, predicate)
        }

        fn insert(
            &self,
            collection: &str,
            record: &wefton_state_ports::store::InsertRecord,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.insert(collection, record)
        }

        fn update(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
            mutator: &mut dyn FnMut(
                &mut wefton_state_ports::store::StoredRecord,
            ) -> Result<
                Option<wefton_state_ports::store::StoredRecord>,
                wefton_foundation::core_error::WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.update(collection, id, expected_version, mutator)
        }

        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.update_many(collection, patches)
        }

        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<bool>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.delete(collection, id, expected_version)
        }

        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
            self.inner.prune(collection, predicate, dry_run)
        }

        fn archive_and_prune(
            &self,
            collection: &str,
            archive_collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            summarize: &mut dyn FnMut(
                &wefton_state_ports::store::StoredRecord,
            ) -> Result<
                wefton_state_ports::store::InsertRecord,
                wefton_foundation::core_error::WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<String>>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner
                .archive_and_prune(collection, archive_collection, predicate, summarize)
        }

        fn commit_audited(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<()>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.commit_audited(changes, obligations)
        }

        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<
            Box<dyn wefton_state_ports::store::AdvisoryLock>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.acquire_file_lock(lock_file, options)
        }
    }

    /// Production ports with the hooked store above.
    struct RaceState<'a> {
        inner: &'a dyn wefton_state_ports::store::StatePorts,
        store: RaceStore<'a>,
    }

    impl wefton_state_ports::store::StatePorts for RaceState<'_> {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self.inner.audit()
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            self.inner.filesystem()
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.inner.credentials()
        }

        fn project_store(
            &self,
            project_id: &str,
        ) -> Result<
            &dyn wefton_state_ports::store::StorePort,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.project_store(project_id)
        }
    }

    #[test]
    fn n03_status_read_racing_failure_write_keeps_newer() {
        // The reviewer's fold-back race, interleaved deterministically: a
        // status read snapshots an older failure event, a concurrent tick
        // records a newer failure before the read allocates its tick, and
        // the newer failure must survive. On the old design the read folds
        // the older event back with a freshly minted tick and overwrites
        // the newer failure; now reads never write at all.
        let fx = setup("n03_status_race_keeps_newer");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the failing tick exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("error"),
            "N03: the tick records a real failure"
        );
        append_host_failure_event(&fx, &fx.root, "host_retention_projects_capped");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        use wefton_state_ports::store::StatePorts;
        let (events_tx, events_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let race = RaceState {
            inner: fx.state.as_ref(),
            store: RaceStore {
                inner: fx.state.store(),
                events: events_tx.clone(),
                release: std::sync::Mutex::new(release_rx),
                gets: std::sync::atomic::AtomicUsize::new(0),
            },
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let status = wefton_maintenance::ops_schedule::host_failure_status(
                    &race,
                    &fx.root,
                    &mut |_| {},
                );
                events_tx
                    .send(RaceEvent::Done(status))
                    .expect("N03: race channel open");
            });
            let read_status = loop {
                match events_rx.recv_timeout(std::time::Duration::from_secs(60)) {
                    Ok(RaceEvent::Started) => {}
                    Ok(RaceEvent::Allocating) => {
                        // Record the newer failure inside the race window:
                        // after the read's snapshot, before its tick.
                        set_claim_token(&fx, &fx.root, "bogus");
                        set_claim_last_pass(&fx, &fx.root, old);
                        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
                        outcome.expect_err("N03: the racing tick fails on its claim");
                        set_claim_token(&fx, &fx.root, "");
                        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
                        release_tx.send(()).expect("N03: race release open");
                    }
                    Ok(RaceEvent::Done(status)) => break status,
                    Err(_) => panic!("N03: the racing status read stalled"),
                }
            };
            match read_status {
                wefton_maintenance::ops_schedule::HostFailureStatus::Failed(found) => {
                    assert_eq!(
                        found.reason, "host_retention_claim_corrupt",
                        "N03: the read sees the recorded failure"
                    );
                }
                other => panic!("N03: the read shows the failure: {other:?}"),
            }
        });
        {
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure record exists");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the record is failed"
            );
            assert_eq!(
                record.fields.get("reason"),
                Some(&JsonValue::String(
                    "host_retention_claim_corrupt".to_string()
                )),
                "N03: the newer failure is never overwritten by the older event"
            );
        }
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the follow-up run exits 0");
        assert_eq!(
            host.get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: --if-due JSON still shows the newer failure"
        );
        let status: serde_json::Value = serde_json::from_str(&run_runner_status(&fx, true))
            .expect("N03: runner status json parses");
        assert_eq!(
            status
                .get("hostMaintenanceLastFailure")
                .and_then(|value| value.get("reason"))
                .and_then(|value| value.as_str()),
            Some("host_retention_claim_corrupt"),
            "N03: runner status JSON still shows the newer failure"
        );
    }

    /// Shared fault-injection and op-log state: while armed, store
    /// updates on one collection fail after a pass-through budget, and
    /// every store update/insert plus every audit append is logged.
    struct ProbeShared {
        log: std::sync::Mutex<Vec<String>>,
        fail_collection: std::sync::Mutex<Option<String>>,
        armed: std::sync::atomic::AtomicBool,
        passed: std::sync::atomic::AtomicUsize,
        skip_first: std::sync::atomic::AtomicUsize,
    }

    impl ProbeShared {
        fn new() -> Self {
            Self {
                log: std::sync::Mutex::new(Vec::new()),
                fail_collection: std::sync::Mutex::new(None),
                armed: std::sync::atomic::AtomicBool::new(false),
                passed: std::sync::atomic::AtomicUsize::new(0),
                skip_first: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn armed_on(&self, collection: &str, skip_first: usize) {
            *self.fail_collection.lock().expect("N03: probe lock") = Some(collection.to_string());
            self.skip_first
                .store(skip_first, std::sync::atomic::Ordering::SeqCst);
            self.passed.store(0, std::sync::atomic::Ordering::SeqCst);
            self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn armed_off(&self) {
            self.armed.store(false, std::sync::atomic::Ordering::SeqCst);
        }

        fn take_log(&self) -> Vec<String> {
            std::mem::take(&mut self.log.lock().expect("N03: probe lock"))
        }

        fn record(&self, entry: String) {
            self.log.lock().expect("N03: probe lock").push(entry);
        }

        fn fail_update(&self, collection: &str) -> bool {
            if !self.armed.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            let target = self.fail_collection.lock().expect("N03: probe lock");
            if target.as_deref() != Some(collection) {
                return false;
            }
            let seen = self
                .passed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            seen >= self.skip_first.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    fn injected_store_fault() -> wefton_foundation::core_error::WeftonError {
        wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "N03: injected store fault".to_string(),
            details: std::collections::BTreeMap::new(),
        }
    }

    /// Production store with op logging and armed update faults.
    struct ProbeStore<'a> {
        inner: &'a dyn wefton_state_ports::store::StorePort,
        shared: &'a ProbeShared,
    }

    impl wefton_state_ports::store::StorePort for ProbeStore<'_> {
        fn get(
            &self,
            collection: &str,
            id: &str,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.get(collection, id)
        }

        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        ) -> Result<
            Vec<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.list(collection, predicate)
        }

        fn insert(
            &self,
            collection: &str,
            record: &wefton_state_ports::store::InsertRecord,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.shared.record(format!("store:insert:{collection}"));
            self.inner.insert(collection, record)
        }

        fn update(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
            mutator: &mut dyn FnMut(
                &mut wefton_state_ports::store::StoredRecord,
            ) -> Result<
                Option<wefton_state_ports::store::StoredRecord>,
                wefton_foundation::core_error::WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.shared.record(format!("store:update:{collection}"));
            if self.shared.fail_update(collection) {
                return Err(injected_store_fault());
            }
            self.inner.update(collection, id, expected_version, mutator)
        }

        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.update_many(collection, patches)
        }

        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<bool>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.delete(collection, id, expected_version)
        }

        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
            self.inner.prune(collection, predicate, dry_run)
        }

        fn archive_and_prune(
            &self,
            collection: &str,
            archive_collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            summarize: &mut dyn FnMut(
                &wefton_state_ports::store::StoredRecord,
            ) -> Result<
                wefton_state_ports::store::InsertRecord,
                wefton_foundation::core_error::WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<String>>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner
                .archive_and_prune(collection, archive_collection, predicate, summarize)
        }

        fn commit_audited(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<()>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.commit_audited(changes, obligations)
        }

        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<
            Box<dyn wefton_state_ports::store::AdvisoryLock>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.acquire_file_lock(lock_file, options)
        }
    }

    /// Production audit log with append logging.
    struct ProbeAudit<'a> {
        inner: &'a dyn wefton_state_ports::audit::AuditPort,
        shared: &'a ProbeShared,
    }

    impl wefton_state_ports::audit::AuditPort for ProbeAudit<'_> {
        fn read_tail(
            &self,
            limit: usize,
            on_read: &mut dyn FnMut(u64),
        ) -> Result<
            Vec<wefton_state_ports::audit::AuditRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.read_tail(limit, on_read)
        }

        fn read_since(
            &self,
            after_seq: u64,
            on_read: &mut dyn FnMut(u64),
        ) -> Result<
            Vec<wefton_state_ports::audit::AuditRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.read_since(after_seq, on_read)
        }

        fn append(
            &self,
            event: &wefton_state_ports::audit::SanitizedAuditEvent,
            on_read: &mut dyn FnMut(u64),
        ) -> Result<
            wefton_state_ports::audit::AuditRecord,
            wefton_foundation::core_error::WeftonError,
        > {
            let record = self.inner.append(event, on_read)?;
            self.shared
                .record(format!("audit:append:{}", record.action));
            Ok(record)
        }

        fn verify(
            &self,
            options: &wefton_state_ports::audit::AuditVerifyOptions,
            on_read: &mut dyn FnMut(u64),
        ) -> Result<
            wefton_state_ports::audit::AuditVerification,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.verify(options, on_read)
        }

        fn archive(
            &self,
            request: &wefton_state_ports::audit::AuditArchiveRequest,
            on_read: &mut dyn FnMut(u64),
        ) -> Result<
            wefton_state_ports::audit::AuditArchiveResult,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.archive(request, on_read)
        }
    }

    /// Production ports with the probe store and audit log above.
    struct ProbeState<'a> {
        inner: &'a dyn wefton_state_ports::store::StatePorts,
        store: ProbeStore<'a>,
        audit: ProbeAudit<'a>,
    }

    impl<'a> ProbeState<'a> {
        fn new(
            inner: &'a dyn wefton_state_ports::store::StatePorts,
            store: &'a dyn wefton_state_ports::store::StorePort,
            audit: &'a dyn wefton_state_ports::audit::AuditPort,
            shared: &'a ProbeShared,
        ) -> Self {
            Self {
                inner,
                store: ProbeStore {
                    inner: store,
                    shared,
                },
                audit: ProbeAudit {
                    inner: audit,
                    shared,
                },
            }
        }
    }

    impl wefton_state_ports::store::StatePorts for ProbeState<'_> {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.audit
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            self.inner.filesystem()
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.inner.credentials()
        }

        fn project_store(
            &self,
            project_id: &str,
        ) -> Result<
            &dyn wefton_state_ports::store::StorePort,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.project_store(project_id)
        }
    }

    #[test]
    fn n03_recovery_audit_append_failure_leaves_status_unchanged() {
        // Recovery whose evidence append fails reports the pending
        // condition and continues: the tick does not fail, the status
        // record keeps its fields, the pending marker stays, and no
        // failure is recorded anywhere. The next tick with a writable
        // audit delivers the held event and converges to clear.
        let fx = setup("n03_recovery_append_pending");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds without its audit"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds without its audit"
        );
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the undelivered pass stays pending"
        );
        let before = {
            use wefton_state_ports::store::StatePorts;
            fx.state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the pass writes its clear")
        };
        let (outcome, warns) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the recovery tick continues past the failed append"),
            wefton_maintenance::ops_schedule::RetentionStart::NotDue,
            "N03: the recovery tick continues past the failed append"
        );
        assert_eq!(warns.len(), 1, "N03: the pending evidence warns once");
        assert!(
            warns[0].contains("audit event") && warns[0].contains("稽核事件"),
            "N03: the warn names the pending evidence in both languages"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let after = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the cleared record stands");
            assert_eq!(
                after.fields, before.fields,
                "N03: the failed append changes no status field"
            );
            assert_eq!(
                host_failure_count(&fx),
                0,
                "N03: the failed append records no failure event"
            );
        }
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the marker stays for the next tick"
        );
        set_audit_writable(&fx, true);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the recovery run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the recovery"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            2,
            "N03: the recovery delivers the held pass event"
        );
        assert!(
            !claim_has_pending(&fx, &fx.root),
            "N03: the delivered pass clears its marker"
        );
    }

    #[test]
    fn n03_recovery_status_error_returned_and_retried() {
        // A status-update error inside recovery fails the tick (it is
        // never a warning plus NotDue): the pending marker stays, the
        // record keeps its fields, and the next tick retries the same
        // finish, which then transitions, delivers and clears the marker.
        // Store faults come from an armed probe around the production
        // ports; the first status update (the start-tick bump) passes so
        // the pass itself starts.
        let fx = setup("n03_recovery_status_retried");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let shared = ProbeShared::new();
        let probe = {
            use wefton_state_ports::store::StatePorts;
            ProbeState::new(
                fx.state.as_ref(),
                fx.state.store(),
                fx.state.audit(),
                &shared,
            )
        };
        shared.armed_on(wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION, 1);
        let (outcome, warns) = run_host_tick_with_state(&fx, &probe, SystemTime::now());
        match outcome.expect("N03: the store fault surfaces as a startup failure") {
            wefton_maintenance::ops_schedule::RetentionStart::StartupFailed { reason } => {
                assert_eq!(
                    reason, "host_retention_claim_unreadable",
                    "N03: the startup failure names the store fault"
                );
            }
            other => panic!("N03: the store fault surfaces as a startup failure: {other:?}"),
        }
        assert_eq!(warns.len(), 1, "N03: the lost recording warns once");
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the unfinished pass stays pending"
        );
        let stalled = {
            use wefton_state_ports::store::StatePorts;
            fx.state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure record stands")
        };
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            assert_eq!(
                stalled.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the failed outcome is preserved"
            );
            assert_eq!(
                stalled.fields.get("fail_tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the failure keeps its own tick"
            );
        }
        // Still armed: the recovery tick returns the status error instead
        // of warning through it, and changes nothing.
        let (outcome, warns) = run_host_tick_with_state(&fx, &probe, SystemTime::now());
        let error = outcome.expect_err("N03: the recovery returns its status error");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "host_retention_claim_unreadable".to_string()
            )),
            "N03: the recovery keeps the store error reason"
        );
        assert_eq!(warns.len(), 1, "N03: the lost recording warns once");
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the marker stays for the retry"
        );
        {
            use wefton_state_ports::store::StatePorts;
            let after = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure record stands");
            assert_eq!(
                after.version, stalled.version,
                "N03: the failed retry writes no version"
            );
            assert_eq!(
                after.fields, stalled.fields,
                "N03: the failed retry writes no field"
            );
            assert_eq!(
                host_pass_count(&fx),
                0,
                "N03: the failed retry delivers no event"
            );
        }
        // Healed: the retry runs the same finish, which transitions,
        // delivers the event and clears the marker.
        shared.armed_off();
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the retry run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the retry"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03: the retry delivers the held pass event"
        );
        assert!(
            !claim_has_pending(&fx, &fx.root),
            "N03: the delivered pass clears its marker"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the retry writes its clear");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the retry clears by the original start tick"
            );
            assert_eq!(
                record.fields.get("tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(3))),
                "N03: the clear moves the counter past the failure"
            );
        }
    }

    #[test]
    fn n03_completion_order_is_status_evidence_marker() {
        // Every pass completion runs status first, evidence second, marker
        // last: the op log of a live pass shows the status finish before
        // the pass-event append, and the append before the final claim
        // update. Any crash therefore leaves the pending marker behind.
        let fx = setup("n03_completion_order_logged");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let shared = ProbeShared::new();
        let probe = {
            use wefton_state_ports::store::StatePorts;
            ProbeState::new(
                fx.state.as_ref(),
                fx.state.store(),
                fx.state.audit(),
                &shared,
            )
        };
        let _ = shared.take_log();
        let (outcome, _) = run_host_tick_with_state(&fx, &probe, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds"
        );
        let log = shared.take_log();
        let status_pos = log
            .iter()
            .rposition(|entry| {
                entry
                    == &format!(
                        "store:update:{}",
                        wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION
                    )
            })
            .expect("N03: the log shows the status finish");
        let evidence_pos = log
            .iter()
            .position(|entry| entry == "audit:append:maintenance.host_pass")
            .expect("N03: the log shows the pass-event append");
        let marker_pos = log
            .iter()
            .rposition(|entry| {
                entry
                    == &format!(
                        "store:update:{}",
                        wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION
                    )
            })
            .expect("N03: the log shows the claim updates");
        assert!(
            status_pos < evidence_pos,
            "N03: the status finish precedes the evidence append: {log:?}"
        );
        assert!(
            evidence_pos < marker_pos,
            "N03: the evidence append precedes the marker removal: {log:?}"
        );
    }

    #[test]
    fn n03_crash_after_status_update_converges() {
        // Crash point after (a): the status update landed but the evidence
        // did not, so the pending marker is still set. Recovery replays the
        // same finish idempotently, delivers the held event and clears the
        // marker, converging to clear with exactly one event.
        let fx = setup("n03_crash_after_status");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the first pass exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started"),
            "N03: the due window runs its pass"
        );
        set_claim_token(&fx, &fx.root, "bogus");
        set_claim_last_pass(&fx, &fx.root, old);
        set_audit_writable(&fx, false);
        assert_audit_append_fails(&fx);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds without its audit"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds without its audit"
        );
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the crash point holds its marker"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03: the crash point holds its event"
        );
        {
            use wefton_foundation::core_error::JsonValue;
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the status update landed");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the crash point already cleared"
            );
        }
        set_audit_writable(&fx, true);
        set_claim_last_pass(&fx, &fx.root, SystemTime::now());
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the recovery run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the recovery"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            2,
            "N03: the recovery delivers exactly one held event"
        );
        assert!(
            !claim_has_pending(&fx, &fx.root),
            "N03: the delivered pass clears its marker"
        );
    }

    #[test]
    fn n03_crash_after_evidence_delivery_converges_without_duplicate() {
        // Crash point after (b): the status update and the evidence append
        // both landed but the marker removal did not. Recovery replays the
        // same finish idempotently, dedupes the delivered event by pass id
        // (no duplicate is appended) and clears the marker. The stuck
        // removal comes from an armed probe around the production ports;
        // the claim write and the finish compare-and-swap pass through.
        let fx = setup("n03_crash_after_evidence");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let shared = ProbeShared::new();
        let probe = {
            use wefton_state_ports::store::StatePorts;
            ProbeState::new(
                fx.state.as_ref(),
                fx.state.store(),
                fx.state.audit(),
                &shared,
            )
        };
        shared.armed_on(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            2,
        );
        let (outcome, warns) = run_host_tick_with_state(&fx, &probe, SystemTime::now());
        assert_eq!(
            outcome.expect("N03: the pass succeeds with a stuck marker"),
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03: the pass succeeds with a stuck marker"
        );
        assert!(warns.is_empty(), "N03: the stuck marker warns nothing");
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the crash point holds its marker"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03: the crash point delivered its event"
        );
        {
            use wefton_foundation::core_error::JsonValue;
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the status update landed");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("cleared".to_string())),
                "N03: the crash point already cleared"
            );
        }
        shared.armed_off();
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the recovery run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the recovery"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03: the recovery dedupes the delivered event"
        );
        assert!(
            !claim_has_pending(&fx, &fx.root),
            "N03: the recovery clears the stuck marker"
        );
    }

    #[test]
    fn n03_crash_before_status_update_converges_on_retry() {
        // Crash point before (a): the pass started and the marker is set
        // but the status update never landed. Recovery retries the same
        // finish, which transitions by the original start tick, then
        // delivers the event and clears the marker. The missing update
        // comes from an armed probe around the production ports; the
        // start-tick bump passes so the pass itself starts.
        let fx = setup("n03_crash_before_status");
        seed_if_due_project(&fx);
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &fx.root, old);
        set_claim_token(&fx, &fx.root, "bogus");
        let (outcome, _) = run_host_tick(&fx, SystemTime::now());
        outcome.expect_err("N03: the tick fails on its corrupt claim");
        set_claim_token(&fx, &fx.root, "");
        set_claim_last_pass(&fx, &fx.root, old);
        let shared = ProbeShared::new();
        let probe = {
            use wefton_state_ports::store::StatePorts;
            ProbeState::new(
                fx.state.as_ref(),
                fx.state.store(),
                fx.state.audit(),
                &shared,
            )
        };
        shared.armed_on(wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION, 1);
        let (outcome, warns) = run_host_tick_with_state(&fx, &probe, SystemTime::now());
        match outcome.expect("N03: the store fault surfaces as a startup failure") {
            wefton_maintenance::ops_schedule::RetentionStart::StartupFailed { reason } => {
                assert_eq!(
                    reason, "host_retention_claim_unreadable",
                    "N03: the startup failure names the store fault"
                );
            }
            other => panic!("N03: the store fault surfaces as a startup failure: {other:?}"),
        }
        assert_eq!(warns.len(), 1, "N03: the lost recording warns once");
        assert!(
            claim_has_pending(&fx, &fx.root),
            "N03: the unfinished pass stays pending"
        );
        assert_eq!(
            host_pass_count(&fx),
            0,
            "N03: the crash point delivered no event"
        );
        {
            use wefton_foundation::core_error::{JsonNumber, JsonValue};
            use wefton_state_ports::store::StatePorts;
            let record = fx
                .state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                    &claim_id_for(&fx.root),
                )
                .expect("N03: read status record")
                .expect("N03: the failure record stands");
            assert_eq!(
                record.fields.get("state"),
                Some(&JsonValue::String("failed".to_string())),
                "N03: the failed outcome is preserved"
            );
            assert_eq!(
                record.fields.get("fail_tick"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                "N03: the failure keeps its own tick"
            );
        }
        shared.armed_off();
        let (code, _project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03: the retry run exits 0");
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03: the passed window only recovers"
        );
        assert!(
            host.get("hostLastFailureReason").is_none(),
            "N03: --if-due shows no failure after the retry"
        );
        assert!(
            host.get("hostFailureHistory").is_none(),
            "N03: --if-due is clear, not unknown"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03: the retry delivers the held pass event"
        );
        assert!(
            !claim_has_pending(&fx, &fx.root),
            "N03: the delivered pass clears its marker"
        );
    }

    #[test]
    fn n03_stale_release_refused() {
        let fx = setup("n03_stale_release_refused");
        let host_root = fx.root.join("host");
        let now = SystemTime::now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        seed_owned_claim(&fx, &host_root, "token-n03-a", 111_111, None, old, old);
        let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
        let lease = wefton::store_lease::open_store_lease_service(&fx.root);
        // Simulate a reclaim in progress: replacement owner holds the claim.
        {
            let id = claim_id_for(&host_root);
            let record = state
                .store()
                .get(
                    wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                    &id,
                )
                .expect("N03: read claim")
                .expect("N03: claim exists");
            let version = record.version;
            let mut pending = std::collections::BTreeMap::from([(
                "token".to_string(),
                JsonValue::String("token-n03-b".to_string()),
            )]);
            state
                .store()
                .update(
                    wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
                    &id,
                    Some(version),
                    &mut |draft| {
                        draft.fields.append(&mut pending);
                        Ok(None)
                    },
                )
                .expect("N03: simulate reclaim");
        }
        let stale = wefton_maintenance::ops_schedule::release_host_retention_claim(
            state.as_ref(),
            &lease,
            &host_root,
            "token-n03-a",
        )
        .expect_err("N03 n03_stale_release_refused: stale token refuses");
        assert_eq!(
            stale.details.get("reason"),
            Some(&JsonValue::String(
                "host_retention_release_refused".to_string()
            )),
            "N03 n03_stale_release_refused: stable reason"
        );
        // The replacement owner keeps the claim: its token still releases.
        wefton_maintenance::ops_schedule::release_host_retention_claim(
            state.as_ref(),
            &lease,
            &host_root,
            "token-n03-b",
        )
        .expect("N03 n03_stale_release_refused: right token frees");
    }

    #[test]
    fn n03_clock_back_no_second_pass() {
        let fx = setup("n03_clock_back_no_second_pass");
        let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
        let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
        let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
        let agents = EmptyAgents;
        let lease = wefton::store_lease::open_store_lease_service(&fx.root);
        let probe = wefton::store_lease::native_owner_probe();
        use wefton_maintenance::ops_schedule::{
            HOST_RETENTION_CLAIM_COLLECTION, RetentionStart, RetentionStartRequest,
            start_host_retention_if_due,
        };
        let now = Arc::new(std::sync::Mutex::new(fixed_base()));
        let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
            Arc::new(ControlledClock { now: now.clone() });
        let host_root = fx.root.join("host");
        let old = clock.now() - std::time::Duration::from_secs(7 * 3_600);
        seed_idle_claim(&fx, &host_root, old);
        seed_if_due_project(&fx);
        let start = || {
            start_host_retention_if_due(
                state.as_ref(),
                process.as_ref(),
                &engine,
                &agents,
                &lease,
                probe.as_ref(),
                &RetentionStartRequest {
                    data_dir: fx.root.clone(),
                    project: if_due_project_record(),
                    host_root: host_root.clone(),
                    engine: None,
                    now: clock.now(),
                },
                &mut |msg| panic!("unexpected warning {msg}"),
            )
            .expect("N03 host retention start")
        };
        let claim = || {
            state
                .store()
                .get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id_for(&host_root))
                .unwrap()
                .unwrap()
        };
        assert_eq!(start(), RetentionStart::Started);
        assert_eq!(host_pass_count(&fx), 1);

        // A backward jump re-arms retention once. A retry at the corrected
        // time must leave the completed claim and the audit count alone.
        *now.lock().unwrap() -= std::time::Duration::from_secs(3_600);
        assert_eq!(start(), RetentionStart::Started);
        assert_eq!(host_pass_count(&fx), 2);
        let corrected = claim();
        assert_eq!(start(), RetentionStart::NotDue);
        assert_eq!(claim(), corrected);
        assert_eq!(host_pass_count(&fx), 2);

        // The next six hours count from the correction, not the old clock.
        *now.lock().unwrap() += std::time::Duration::from_secs(6 * 3_600 - 1);
        assert_eq!(start(), RetentionStart::NotDue);
        assert_eq!(claim(), corrected);
        assert_eq!(host_pass_count(&fx), 2);
        *now.lock().unwrap() += std::time::Duration::from_secs(1);
        assert_eq!(start(), RetentionStart::Started);
        assert_eq!(host_pass_count(&fx), 3);
    }

    #[test]
    fn n03_killed_owner_reclaims() {
        let fx = setup("n03_killed_owner_reclaims");
        let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
        let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
        let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
        let agents = EmptyAgents;
        let lease = wefton::store_lease::open_store_lease_service(&fx.root);
        let probe = wefton::store_lease::native_owner_probe();
        let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = Arc::new(ControlledClock {
            now: Arc::new(std::sync::Mutex::new(fixed_base())),
        });
        let host_root = fx.root.join("host");
        let now = clock.now();
        let old = now - std::time::Duration::from_secs(7 * 3_600);
        // Dead owner mid-pass: pid that never exists, last pass still old.
        seed_owned_claim(&fx, &host_root, "token-dead-n03", u32::MAX, None, old, old);
        seed_if_due_project(&fx);
        let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
            data_dir: fx.root.clone(),
            project: if_due_project_record(),
            host_root: host_root.clone(),
            engine: None,
            now,
        };
        let mut warn = |_: &str| panic!("unexpected warn call");
        let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
            state.as_ref(),
            process.as_ref(),
            &engine,
            &agents,
            &lease,
            probe.as_ref(),
            &request,
            &mut warn,
        )
        .expect("N03 n03_killed_owner_reclaims: reclaim start runs");
        assert_eq!(
            outcome,
            wefton_maintenance::ops_schedule::RetentionStart::Started,
            "N03 n03_killed_owner_reclaims: dead owner reclaims"
        );
        assert_eq!(
            host_pass_count(&fx),
            1,
            "N03 n03_killed_owner_reclaims: one pass, no duplicate"
        );
        // No stale worker: the lease is free after the bounded thread joins.
        let lease_id = format!("host-retention-{}", claim_id_for(&host_root));
        assert!(
            matches!(
                lease.liveness(&lease_id),
                wefton_state_ports::store::object_lease::ObjectLiveness::Dead
            ),
            "N03 n03_killed_owner_reclaims: no stale worker holds the lease"
        );
    }

    #[test]
    fn n03_not_due_no_write_no_process() {
        let fx = setup("n03_not_due_no_write_no_process");
        seed_if_due_project(&fx);
        // First run records the per-project pass and the host baseline.
        let (code, _per_project, _host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(
            code, 0,
            "N03 n03_not_due_no_write_no_process: setup exits 0"
        );
        let host_before = host_pass_count(&fx);
        let before = snapshot(&fx.root);
        let (code, per_project, host) = run_if_due_json(&fx, IF_DUE_PROJECT);
        assert_eq!(code, 0, "N03 n03_not_due_no_write_no_process: exits 0");
        assert_eq!(
            per_project.get("outcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03 n03_not_due_no_write_no_process: per-project not due"
        );
        assert_eq!(
            host.get("hostOutcome").and_then(|value| value.as_str()),
            Some("not_due"),
            "N03 n03_not_due_no_write_no_process: host not due"
        );
        assert_eq!(
            host_pass_count(&fx),
            host_before,
            "N03 n03_not_due_no_write_no_process: no second pass"
        );
        let after = snapshot(&fx.root);
        assert_eq!(
            before, after,
            "N03 n03_not_due_no_write_no_process: not due writes nothing"
        );
        // No resident worker: the host lease is free when idle.
        let lease = wefton::store_lease::open_store_lease_service(&fx.root);
        let lease_id = format!("host-retention-{}", claim_id_for(&fx.root));
        assert!(
            matches!(
                lease.liveness(&lease_id),
                wefton_state_ports::store::object_lease::ObjectLiveness::Dead
                    | wefton_state_ports::store::object_lease::ObjectLiveness::Unknown { .. }
            ),
            "N03 n03_not_due_no_write_no_process: no worker holds the lease"
        );
    }
}
