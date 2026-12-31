use super::fixtures_fs::MemFs;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_policy_records::EffectivePolicy;
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_execution_ports::process::GitRunOutput;
use wefton_execution_ports::process::GitRunPort;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::audit::AuditRecord;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::StoredRecord;

pub(crate) const PROJ: &str = "proj_11111111111111111111111111111111";
pub(crate) const WORKER: &str = "agent_11111111111111111111111111111111";
pub(crate) const PEER: &str = "agent_22222222222222222222222222222222";
pub(crate) const ACTOR: &str = "human:tester";
pub(crate) const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
pub(crate) const OTHER_HEAD: &str = "ffffffffffffffffffffffffffffffffffffffff";

pub(crate) fn unused(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fixture: {what} is not used by these tests"),
        details: BTreeMap::new(),
    }
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(crate) fn object(fields: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GitCopyState {
    pub(crate) head: String,
    pub(crate) dirty: bool,
    pub(crate) fail: bool,
    pub(crate) user_identity: Option<(String, String)>,
}

pub(crate) struct FakeGit {
    copies: Mutex<HashMap<PathBuf, GitCopyState>>,
    calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
    pub(crate) real_git: Mutex<Option<(PathBuf, String)>>,
}

impl FakeGit {
    pub(crate) fn new() -> Self {
        Self {
            copies: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
            real_git: Mutex::new(None),
        }
    }

    pub(crate) fn seed(&self, cwd: &Path, state: GitCopyState) {
        self.copies.lock().unwrap().insert(cwd.to_owned(), state);
    }

    pub(crate) fn call_count(&self, needle: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, args)| args.iter().any(|arg| arg == needle))
            .count()
    }

    fn out(code: i32, stdout: &[u8]) -> Result<GitRunOutput, WeftonError> {
        Ok(GitRunOutput {
            exit_code: code,
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
        })
    }
}

impl GitRunPort for FakeGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        _env: &ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((cwd.to_owned(), args.to_vec()));
        if let Some((repo, base)) = self.real_git.lock().unwrap().as_ref() {
            let mapped: Vec<_> = args.iter().map(|a| a.replace(HEAD, base)).collect();
            let out = std::process::Command::new("git")
                .current_dir(repo)
                .args(mapped)
                .output()
                .unwrap();
            return Ok(GitRunOutput {
                exit_code: out.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&out.stdout)
                    .replace(base, HEAD)
                    .into_bytes(),
                stderr: out.stderr,
            });
        }
        let tail: Vec<&str> = args
            .iter()
            .skip_while(|arg| arg.starts_with("--git-dir") || arg.starts_with("--work-tree"))
            .map(String::as_str)
            .collect();
        let state = self
            .copies
            .lock()
            .unwrap()
            .get(cwd)
            .cloned()
            .unwrap_or_default();
        if state.fail {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "fixture git failed".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("git_failed".into()),
                )]),
            });
        }
        match tail.as_slice() {
            ["cat-file", "-t", "HEAD"] => Self::out(0, b"commit\n"),
            ["ls-tree", "-rlz", "HEAD"] => Self::out(0, b""),
            ["ls-files", "-v", "-z"] => Self::out(0, b""),
            ["read-tree", "--reset", "-u", "HEAD"] => Self::out(0, b""),
            args if args.contains(&"status") => {
                if state.dirty {
                    Self::out(0, b" M hello.txt\n")
                } else {
                    Self::out(0, b"")
                }
            }
            ["config", "user.name"] => match &state.user_identity {
                Some((name, _)) => Self::out(0, format!("{name}\n").as_bytes()),
                None => Self::out(1, b""),
            },
            ["config", "user.email"] => match &state.user_identity {
                Some((_, email)) => Self::out(0, format!("{email}\n").as_bytes()),
                None => Self::out(1, b""),
            },
            ["rev-parse", "HEAD"] => Self::out(0, state.head.as_bytes()),
            ["for-each-ref", "--format=%(refname)"] => Self::out(0, b"refs/heads/main\n"),
            ["rev-list", "--objects", _, "--not", expected, "--"] => {
                if state.head == *expected {
                    Self::out(0, b"")
                } else {
                    Self::out(0, state.head.as_bytes())
                }
            }
            ["branch", "-r", "--contains", "HEAD"] => Self::out(0, b""),
            _ => Err(unused("FakeGit::run_git")),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AgentRow {
    project: String,
    status: String,
    worktree: String,
    peers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LockMode {
    Held,
    Contended,
    Error,
}

pub(crate) struct FakeAgents {
    pub(crate) rows: Mutex<HashMap<String, AgentRow>>,
    pub(crate) get_error: Mutex<Option<WeftonError>>,
    pub(crate) list_error: Mutex<bool>,
    pub(crate) lock_mode: Mutex<LockMode>,
    lock_calls: Mutex<usize>,
}

impl FakeAgents {
    pub(crate) fn new() -> Self {
        Self {
            rows: Mutex::new(HashMap::new()),
            get_error: Mutex::new(None),
            list_error: Mutex::new(false),
            lock_mode: Mutex::new(LockMode::Held),
            lock_calls: Mutex::new(0),
        }
    }

    pub(crate) fn seed(&self, id: &str, row: AgentRow) {
        self.rows.lock().unwrap().insert(id.into(), row);
    }
}

pub(crate) fn agent_row(project: &str, worktree: &str, status: &str, peers: &[&str]) -> AgentRow {
    AgentRow {
        project: project.into(),
        status: status.into(),
        worktree: worktree.into(),
        peers: peers.iter().map(|peer| peer.to_string()).collect(),
    }
}

pub(crate) fn agent_json(id: &str, row: &AgentRow) -> JsonValue {
    object(&[
        ("id", text(id)),
        ("projectId", text(&row.project)),
        ("role", text("worker")),
        ("worktree", text(&row.worktree)),
        ("status", text(&row.status)),
    ])
}

struct FakeLock {
    held: bool,
}

impl wefton_feature_ports::agents::AgentLockHandle for FakeLock {
    fn path(&self) -> PathBuf {
        PathBuf::from("/locks/fixture")
    }

    fn token(&self) -> String {
        "fixture".into()
    }

    fn lost(&self) -> bool {
        false
    }

    fn is_held(&self) -> bool {
        self.held
    }

    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl wefton_feature_ports::agents::AgentService for FakeAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Err(unused("FakeAgents::roster"))
    }

    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Err(unused("FakeAgents::current_leader"))
    }

    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Err(unused("FakeAgents::admitted_work"))
    }

    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Err(unused("FakeAgents::bindings"))
    }

    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Err(unused("FakeAgents::capabilities"))
    }

    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        *self.lock_calls.lock().unwrap() += 1;
        match *self.lock_mode.lock().unwrap() {
            LockMode::Held => Ok(Box::new(FakeLock { held: true })),
            LockMode::Contended => Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "fixture lock held".into(),
                details: BTreeMap::from([("reason".into(), JsonValue::String("lock_busy".into()))]),
            }),
            LockMode::Error => Err(unused("FakeAgents::wait_agent_lock")),
        }
    }

    fn get_agent(&self, agent_id: &str) -> Result<JsonValue, WeftonError> {
        if let Some(error) = self.get_error.lock().unwrap().clone() {
            return Err(error);
        }
        self.rows
            .lock()
            .unwrap()
            .get(agent_id)
            .map(|row| agent_json(agent_id, row))
            .ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "agent not found".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("agent_not_found".into()),
                )]),
            })
    }

    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(unused("FakeAgents::resolve_agent_id"))
    }

    fn list_agent_rows(
        &self,
        project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        if *self.list_error.lock().unwrap() {
            return Err(unused("FakeAgents::list_agent_rows"));
        }
        let rows = self.rows.lock().unwrap();
        let mut out: Vec<(String, JsonValue)> = rows
            .iter()
            .filter(|(_, row)| row.project == project_id)
            .map(|(id, row)| {
                let mut value = agent_json(id, row);
                if let JsonValue::Object(fields) = &mut value {
                    fields.insert(
                        "sharedWorktreeWith".into(),
                        JsonValue::Array(
                            row.peers
                                .iter()
                                .map(|peer| object(&[("agentId", text(peer))]))
                                .collect(),
                        ),
                    );
                }
                (id.clone(), value)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out.into_iter().map(|(_, value)| value).collect())
    }

    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::spawn_agent"))
    }

    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("FakeAgents::retire_agent"))
    }

    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("FakeAgents::get_agent_refs"))
    }

    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::inspect_agent"))
    }

    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::leader_status"))
    }

    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::transfer_leadership"))
    }

    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::insights_for"))
    }

    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::say_agent"))
    }

    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::ask_agent"))
    }

    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::begin_ask"))
    }

    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::wait_run"))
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
        Err(unused("FakeAgents::agent_runs"))
    }

    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::request_status"))
    }

    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeAgents::runner_status"))
    }

    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(unused("FakeAgents::active_worktree_count"))
    }
}

pub(crate) fn task_json(id: &str, assignee: Option<&str>, state: &str) -> JsonValue {
    object(&[
        ("id", text(id)),
        ("projectId", text(PROJ)),
        ("creator", text(ACTOR)),
        ("assignee", assignee.map(text).unwrap_or(JsonValue::Null)),
        ("state", text(state)),
    ])
}

pub(crate) struct FakeTasks {
    pub(crate) rows: Mutex<Vec<JsonValue>>,
    pub(crate) list_error: Mutex<bool>,
}

impl FakeTasks {
    pub(crate) fn new() -> Self {
        Self {
            rows: Mutex::new(Vec::new()),
            list_error: Mutex::new(false),
        }
    }
}

impl wefton_feature_ports::messages::MessageService for FakeTasks {
    fn tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        Err(unused("FakeTasks::tasks"))
    }

    fn queued_tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        Err(unused("FakeTasks::queued_tasks"))
    }

    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        Err(unused("FakeTasks::eligibility"))
    }

    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(unused("FakeTasks::accept_notice"))
    }

    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(unused("FakeTasks::receipt"))
    }

    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(unused("FakeTasks::escalate_wake"))
    }

    fn settle(
        &self,
        _task_id: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        Err(unused("FakeTasks::settle"))
    }

    fn send(
        &self,
        _input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        Err(unused("FakeTasks::send"))
    }

    fn get_task(&self, _task_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::get_task"))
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
        Err(unused("FakeTasks::create_task"))
    }

    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::delegate_task"))
    }

    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[JsonValue],
        _checks: &[JsonValue],
        _summary: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::report_task"))
    }

    fn cancel_task(&self, _task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::cancel_task"))
    }

    fn list_tasks(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        if *self.list_error.lock().unwrap() {
            return Err(unused("FakeTasks::list_tasks"));
        }
        Ok(self.rows.lock().unwrap().clone())
    }

    fn inbox(&self, _agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::inbox"))
    }

    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::queue"))
    }

    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::advance_delivery"))
    }

    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::withdraw_message"))
    }

    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::say_agent"))
    }

    fn wait_for_events(
        &self,
        _request: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("FakeTasks::wait_for_events"))
    }
}

pub(crate) struct FakeStore {
    pub(crate) projects: Mutex<HashMap<String, StoredRecord>>,
}

impl FakeStore {
    pub(crate) fn seed(&self, id: &str, fields: BTreeMap<String, JsonValue>) {
        self.projects.lock().unwrap().insert(
            id.into(),
            StoredRecord {
                id: id.into(),
                version: 1,
                fields,
            },
        );
    }
}

impl wefton_state_ports::store::StorePort for FakeStore {
    fn get(&self, _collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self.projects.lock().unwrap().get(id).cloned())
    }

    fn list(
        &self,
        _collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .values()
            .filter(|row| predicate(row))
            .cloned()
            .collect())
    }

    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<wefton_state_ports::store::DurableCommit<StoredRecord>, WeftonError> {
        Err(unused("FakeStore::insert"))
    }

    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<StoredRecord>, WeftonError> {
        Err(unused("FakeStore::update"))
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unused("FakeStore::update_many"))
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        Err(unused("FakeStore::delete"))
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unused("FakeStore::prune"))
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        Err(unused("FakeStore::archive_and_prune"))
    }

    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        Err(unused("FakeStore::commit_audited"))
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(unused("FakeStore::acquire_file_lock"))
    }
}

pub(crate) struct FakeAudit {
    pub(crate) events: Mutex<Vec<JsonValue>>,
}

impl FakeAudit {
    pub(crate) fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }
}

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused("FakeAudit::read_tail"))
    }

    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused("FakeAudit::read_since"))
    }

    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let value = wefton_state_ports::audit::sanitized_audit_event_value(event).clone();
        self.events.lock().unwrap().push(value.clone());
        Ok(AuditRecord {
            seq: 1,
            ts: SystemTime::UNIX_EPOCH,
            actor: ACTOR.into(),
            action: "append".into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: value,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        })
    }

    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Err(unused("FakeAudit::verify"))
    }

    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Err(unused("FakeAudit::archive"))
    }
}

pub(crate) struct FakeClock;

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600)
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unused("FakeClock::reconcile_clock"))
    }
}

pub(crate) struct FakeEffects;

impl wefton_feature_ports::intake::EffectAuthorization for FakeEffects {
    fn authorize_effect(
        &self,
        principal: &str,
        operation: &str,
        scope: &wefton_feature_ports::intake::EffectScope,
    ) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> {
        Ok(wefton_feature_ports::intake::EffectEvidence {
            decision_id: "fixture".into(),
            principal: principal.into(),
            operation: operation.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }

    fn with_effect(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        effect()
    }

    fn with_native_writer(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _read_scopes: &[wefton_feature_ports::intake::EffectScope],
        _spawn: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            WeftonError,
        >,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unused("FakeEffects::with_native_writer"))
    }
}

pub(crate) struct FakeCreds;

impl wefton_state_ports::credentials::CredentialPort for FakeCreds {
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
        Err(unused("FakeCreds::save"))
    }

    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(unused("FakeCreds::acquire"))
    }
}

pub(crate) struct FakeStatusExclusion;

impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status(
        &self,
        _repo: &Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    }
}

pub(crate) struct FakeLaunchAuth;

impl wefton_feature_ports::isolation::LaunchAuthorization for FakeLaunchAuth {
    fn authorize(
        &self,
        _policy: &EffectivePolicy,
    ) -> Result<wefton_contracts::platform_policy_records::PolicyDecisionResult, WeftonError> {
        Err(unused("FakeLaunchAuth::authorize"))
    }

    fn authorize_recovery(
        &self,
        _request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<wefton_contracts::platform_policy_records::PolicyDecisionResult, WeftonError> {
        Err(unused("FakeLaunchAuth::authorize_recovery"))
    }
}

pub(crate) struct FakeIsolation;

impl wefton_feature_ports::isolation::IsolationService for FakeIsolation {
    fn authorize_launch(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError> {
        Err(unused("FakeIsolation::authorize_launch"))
    }

    fn prepare_mount(
        &self,
        _plan: &wefton_feature_ports::isolation::MountPlan,
    ) -> Result<wefton_feature_ports::isolation::MountPlan, WeftonError> {
        Err(unused("FakeIsolation::prepare_mount"))
    }

    fn credential_context(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> {
        Err(unused("FakeIsolation::credential_context"))
    }

    fn egress_plan(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::isolation::EgressPlan, WeftonError> {
        Err(unused("FakeIsolation::egress_plan"))
    }

    fn launch_context(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> {
        Err(unused("FakeIsolation::launch_context"))
    }
}

pub(crate) struct FakeProcess;

impl wefton_execution_ports::process::ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unused("FakeProcess::wait_exit"))
    }

    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unused("FakeProcess::spawn_detached"))
    }

    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(unused("FakeProcess::spawn"))
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unused("FakeProcess::check_fresh_identity"))
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unused("FakeProcess::sample_activity"))
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unused("FakeProcess::close_tree"))
    }
}

pub(crate) struct FakeBackend;

impl wefton_execution_ports::isolation_backend::IsolationBackend for FakeBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(unused("FakeBackend::engine_command"))
    }

    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(unused("FakeBackend::probe"))
    }

    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: _request.interface_revision.clone(),
                schema_version: _request.schema_version,
                request_id: _request.request_id.clone(),
                scope: _request.scope.clone(),
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "fixture_unavailable".into(),
                retryable: false,
                phase: String::new(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: String::new(),
                message_args: BTreeMap::new(),
                remedy_key: String::new(),
            },
        ))
    }

    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(unused("FakeBackend::network_apply"))
    }

    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(unused("FakeBackend::exec_bounded"))
    }
}

pub(crate) struct FakeProbe;

impl wefton_projects::worktree_share::HostPathProbe for FakeProbe {
    fn real_path(&self, _path: &str) -> Result<Option<String>, WeftonError> {
        Err(unused("FakeProbe::real_path"))
    }

    fn is_directory(&self, _path: &str) -> bool {
        false
    }
}

pub(crate) struct FakeState {
    pub(crate) store: FakeStore,
    pub(crate) audit: Arc<FakeAudit>,
    pub(crate) fs: MemFs,
    pub(crate) creds: FakeCreds,
}

impl wefton_state_ports::store::StatePorts for FakeState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn AuditPort {
        self.audit.as_ref()
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.creds
    }

    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Err(unused("FakeState::project_store"))
    }
}
