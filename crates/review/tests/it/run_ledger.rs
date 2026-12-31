//! Run ledger, blind review, query, export and verify over an in-memory
//! store port. End-to-end acceptance through the real command line and file
//! store lives in the `n01_review_cli` suite.
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review::ledger::{
    AcceptanceTests, Grader, IdentitySnapshot, ReviewPurpose, SignedReview,
};
use wefton_review::review::ledger_query::{LedgerPurposeFilter, LedgerQuery, LedgerQueryOutcome};
use wefton_review::review::run_ledger;
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, StorePort, StoredRecord,
};

mod collect_query;
mod completion_export;
mod seal_verify;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct MemoryStore {
    records: Mutex<HashMap<(String, String), StoredRecord>>,
}

impl MemoryStore {
    fn new() -> Self {
        Self {
            records: Mutex::new(HashMap::new()),
        }
    }

    fn seed(&self, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
        self.insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .expect("seed");
    }
}

struct MemoryLock;

impl AdvisoryLock for MemoryLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

fn unsupported(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not implemented in memory store".to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

impl StorePort for MemoryStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(lock(&self.records)
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let mut out: Vec<StoredRecord> = lock(&self.records)
            .iter()
            .filter(|entry| entry.0.0 == collection && predicate(entry.1))
            .map(|entry| entry.1.clone())
            .collect();
        out.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(out)
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), record.id.clone());
        let mut records = lock(&self.records);
        if records.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "record already exists".to_string(),
                details: BTreeMap::new(),
            });
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let mut records = lock(&self.records);
        let mut row = records.get(&key).cloned().ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "record not found".to_string(),
            details: BTreeMap::new(),
        })?;
        if expected_version.is_some_and(|version| version != row.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".to_string(),
                details: BTreeMap::new(),
            });
        }
        if let Some(next) = mutator(&mut row)? {
            row = next;
        }
        row.version += 1;
        records.insert(key, row.clone());
        Ok(DurableCommit { value: row })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unsupported("update_many"))
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit {
            value: lock(&self.records)
                .remove(&(collection.to_string(), id.to_string()))
                .is_some(),
        })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unsupported("prune"))
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unsupported("archive_and_prune"))
    }

    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(unsupported("commit_audited"))
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(MemoryLock))
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn snapshot(identity: &str) -> IdentitySnapshot {
    IdentitySnapshot {
        identity: identity.to_string(),
        runtime: None,
        vendor: None,
        effort: None,
        reason: None,
        admitted_choice_id: None,
    }
}

fn signed_review(review_id: &str, task_id: &str, round: u32, verdict: Verdict) -> SignedReview {
    SignedReview {
        review: wefton_review::review_record::StoredReview {
            id: review_id.to_string(),
            reviewer_agent_id: "agent-reviewer".to_string(),
            verdict,
            summary: None,
            artifact: None,
            report_revision: 7,
            at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            checks: Vec::new(),
            read_only_review: false,
        },
        project_id: "proj-a".to_string(),
        batch: None,
        task_id: Some(task_id.to_string()),
        request_id: Some(format!("req-{review_id}")),
        artifact_id: format!("art-{review_id}"),
        loop_id: None,
        loop_kind: None,
        round,
        purpose: ReviewPurpose::Production,
        author: snapshot("agent-author"),
        reviewer: snapshot("agent-reviewer"),
        findings: Vec::new(),
        brief_had_acceptance_tests: AcceptanceTests::Yes,
        diff_lines: Some(10),
        diff_lines_reason: None,
        touched_file_count: Some(2),
        snapshot_file_count: None,
        grader: Grader::Code,
        transcript_refs: Vec::new(),
        evidence_refs: Vec::new(),
        audit_of: None,
        author_alias: None,
    }
}

fn seed_task(store: &MemoryStore, task_id: &str) {
    store.seed(
        "tasks",
        task_id,
        BTreeMap::from([
            ("projectId".to_string(), text("proj-a")),
            ("state".to_string(), text("REPORTED")),
            ("assignee".to_string(), text("agent-author")),
            ("reviewerAgentId".to_string(), text("agent-reviewer")),
            ("reportRevision".to_string(), unsigned(7)),
            ("reworkRound".to_string(), unsigned(0)),
        ]),
    );
}

fn seed_agent(store: &MemoryStore, agent_id: &str) {
    store.seed(
        "agents",
        agent_id,
        BTreeMap::from([
            ("projectId".to_string(), text("proj-a")),
            ("runtimePluginId".to_string(), text("openai.codex")),
            ("modelId".to_string(), text("gpt")),
            ("effort".to_string(), text("high")),
            ("createdAt".to_string(), text("2026-01-01T00:00:00Z")),
            ("status".to_string(), text("IDLE")),
        ]),
    );
}

fn seed_turn(store: &MemoryStore, id: &str, agent: &str, turn: &str) {
    seed_turn_for_task(store, id, agent, turn, "task-1", "native-rpc");
}

fn seed_turn_for_task(
    store: &MemoryStore,
    id: &str,
    agent: &str,
    turn: &str,
    task_id: &str,
    kind: &str,
) {
    let mut fields = BTreeMap::from([
        ("kind".to_string(), text(kind)),
        ("action".to_string(), text("send_turn")),
        ("projectId".to_string(), text("proj-a")),
        ("taskIds".to_string(), JsonValue::Array(vec![text(task_id)])),
        ("agentId".to_string(), text(agent)),
        ("runId".to_string(), text("run-1")),
        ("runtimeId".to_string(), text("openai.codex")),
        ("model".to_string(), text("gpt")),
        ("effort".to_string(), text("high")),
        ("turnId".to_string(), text(turn)),
        ("status".to_string(), text("completed")),
        ("ok".to_string(), JsonValue::Bool(true)),
        ("durationMs".to_string(), unsigned(1200)),
        ("tokensIn".to_string(), unsigned(100)),
        ("tokensOut".to_string(), unsigned(50)),
        ("tokensCacheRead".to_string(), JsonValue::Null),
        ("tokensCacheWrite".to_string(), JsonValue::Null),
        ("tokensTotal".to_string(), unsigned(150)),
        ("tokensSource".to_string(), text("openai.codex")),
        ("tokensModel".to_string(), text("gpt")),
        ("tokensReason".to_string(), text("none")),
    ]);
    let hash = run_ledger::chain_body_hash(&fields).expect("hash turn");
    fields.insert("ledgerBodyHash".to_string(), text(&hash));
    store.seed("host-run-records", id, fields);
    run_ledger::chain_append(store, task_id, "turn", "host-run-records", id, &hash)
        .expect("chain turn");
}

/// A turn row stored beside the run with no written hash and no chain link.
fn seed_unlinked_turn(store: &MemoryStore, id: &str, turn: &str, task_id: &str) {
    store.seed(
        "host-run-records",
        id,
        BTreeMap::from([
            ("kind".to_string(), text("native-rpc")),
            ("action".to_string(), text("send_turn")),
            ("projectId".to_string(), text("proj-a")),
            ("taskId".to_string(), text(task_id)),
            ("taskIds".to_string(), JsonValue::Array(vec![text(task_id)])),
            ("agentId".to_string(), text("agent-author")),
            ("runId".to_string(), text("run-1")),
            ("turnId".to_string(), text(turn)),
            ("status".to_string(), text("completed")),
            ("ok".to_string(), JsonValue::Bool(true)),
        ]),
    );
}

fn unlinked_row_of(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("unlinkedRow")
}

fn count_kind(store: &MemoryStore, kind: &str) -> usize {
    run_ledger::collect(store, "proj-a", "task-1")
        .expect("collect")
        .iter()
        .filter(|body| body.kind == kind)
        .count()
}

fn chained_run() -> MemoryStore {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_turn(&store, "turn-row-1", "agent-author", "turn-1");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    store
}

fn seed_message(store: &MemoryStore, id: &str, task_id: &str) {
    store.seed(
        "messages",
        id,
        BTreeMap::from([
            ("message_id".to_string(), text(id)),
            ("project_id".to_string(), text("proj-a")),
            ("from".to_string(), text("agent-author")),
            ("to".to_string(), text("agent-reviewer")),
            ("type".to_string(), text("QUESTION")),
            ("task_id".to_string(), text(task_id)),
            ("delivery_state".to_string(), text("ACKNOWLEDGED")),
            ("outcome".to_string(), text("review_recorded")),
            ("queued_at".to_string(), text("2026-01-01T00:00:00Z")),
            (
                "body".to_string(),
                JsonValue::Object(BTreeMap::from([
                    ("kind".to_string(), text("review_request")),
                    ("taskId".to_string(), text(task_id)),
                    ("reportRevision".to_string(), unsigned(7)),
                ])),
            ),
        ]),
    );
}

fn reason_of(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

fn bundle_records(bundle: &JsonValue) -> &Vec<JsonValue> {
    let JsonValue::Object(header) = bundle else {
        panic!("bundle object");
    };
    let Some(JsonValue::Array(records)) = header.get("records") else {
        panic!("bundle records");
    };
    records
}

fn bundle_records_mut(bundle: &mut JsonValue) -> &mut Vec<JsonValue> {
    let JsonValue::Object(header) = bundle else {
        panic!("bundle object");
    };
    let Some(JsonValue::Array(records)) = header.get_mut("records") else {
        panic!("bundle records");
    };
    records
}

fn seed_approval(store: &MemoryStore, id: &str, requested_by: &str, decision: &str, project: &str) {
    store.seed(
        "approvals",
        id,
        BTreeMap::from([
            ("projectId".to_string(), text(project)),
            ("requestedBy".to_string(), text(requested_by)),
            ("action".to_string(), text("file_delete")),
            ("scope".to_string(), text("/work/scratch")),
            ("rationale".to_string(), text("cleanup")),
            ("requiresHuman".to_string(), JsonValue::Bool(true)),
            ("decision".to_string(), text(decision)),
            (
                "decidedBy".to_string(),
                text(if decision == "PENDING" {
                    ""
                } else {
                    "human:operator"
                }),
            ),
            ("createdAt".to_string(), text("2026-01-01T00:00:00Z")),
            ("expiresAt".to_string(), text("2026-01-02T00:00:00Z")),
        ]),
    );
}

/// Model the stored state production leaves after one approval
/// consumption: the consumed approval and its action record, each carrying
/// its written hash and linked into the run's chain. A consumption with no
/// task is bound to no run and is written unchained.
fn seed_consumed(store: &MemoryStore, id: &str, consumed_task: Option<&str>) {
    let Some(task) = consumed_task else {
        store
            .update("approvals", id, None, &mut |row| {
                row.fields
                    .insert("consumedAt".to_string(), text("2026-01-01T01:00:00Z"));
                Ok(None)
            })
            .expect("mark consumption");
        return;
    };
    let mut approval_hash = String::new();
    store
        .update("approvals", id, None, &mut |row| {
            row.fields
                .insert("consumedAt".to_string(), text("2026-01-01T01:00:00Z"));
            row.fields.insert("consumedTaskId".to_string(), text(task));
            approval_hash = run_ledger::chain_body_hash(&row.fields).expect("hash approval");
            row.fields
                .insert("ledgerBodyHash".to_string(), text(&approval_hash));
            Ok(None)
        })
        .expect("stamp consumption");
    let action_hash = seed_action_audit(store, id, task);
    run_ledger::chain_append(store, task, "approval", "approvals", id, &approval_hash)
        .expect("chain approval");
    run_ledger::chain_append(
        store,
        task,
        "approval",
        "action-audit",
        &format!("execute:{id}"),
        &action_hash,
    )
    .expect("chain action record");
}

fn seed_action_audit(store: &MemoryStore, approval_id: &str, task_id: &str) -> String {
    let mut fields = BTreeMap::from([
        ("projectId".to_string(), text("proj-a")),
        ("action".to_string(), text("action.execute")),
        ("approvalId".to_string(), text(approval_id)),
        ("taskId".to_string(), text(task_id)),
    ]);
    let body_hash = run_ledger::chain_body_hash(&fields).expect("hash action record");
    fields.insert("ledgerBodyHash".to_string(), text(&body_hash));
    store.seed("action-audit", &format!("execute:{approval_id}"), fields);
    body_hash
}

fn seed_admission(store: &MemoryStore, agent: &str, turn: &str, task_id: &str) {
    let id = format!("admission:{turn}");
    let mut fields = BTreeMap::from([
        ("projectId".to_string(), text("proj-a")),
        ("agentId".to_string(), text(agent)),
        ("taskId".to_string(), text(task_id)),
        ("turnId".to_string(), text(turn)),
        ("runId".to_string(), text("run-1")),
        ("runtimeId".to_string(), text("openai.codex")),
        ("runtimeVersion".to_string(), text("1.0")),
        ("ready".to_string(), JsonValue::Bool(true)),
        ("decision".to_string(), text("capability_ready")),
        ("probeResult".to_string(), text("ready")),
        ("probeError".to_string(), JsonValue::Null),
        (
            "requirements".to_string(),
            JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                ("capability".to_string(), text("usage-reading")),
                (
                    "acceptedLevels".to_string(),
                    JsonValue::Array(vec![text("native"), text("emulated")]),
                ),
            ]))]),
        ),
        (
            "capabilityResult".to_string(),
            JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                ("runtimeId".to_string(), text("openai.codex")),
                ("runtimeVersion".to_string(), text("1.0")),
                (
                    "modes".to_string(),
                    JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                        ("mode".to_string(), text("usage-reading")),
                        (
                            "levels".to_string(),
                            JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                                ("capability".to_string(), text("usage-reading")),
                                ("level".to_string(), text("native")),
                            ]))]),
                        ),
                    ]))]),
                ),
                (
                    "evidenceRefs".to_string(),
                    JsonValue::Array(vec![text("digest-1")]),
                ),
            ]))]),
        ),
        ("model".to_string(), text("gpt")),
        ("recordedAt".to_string(), text("2026-01-01T00:00:00Z")),
    ]);
    let body_hash = run_ledger::chain_body_hash(&fields).expect("hash admission");
    fields.insert("ledgerBodyHash".to_string(), text(&body_hash));
    store.seed("runtime-admissions", &id, fields);
    run_ledger::chain_append(
        store,
        task_id,
        "capability",
        "runtime-admissions",
        &id,
        &body_hash,
    )
    .expect("chain admission");
}

fn query_all(
    store: &MemoryStore,
    task: Option<&str>,
    limit: Option<u32>,
    cursor: Option<String>,
) -> wefton_review::review::ledger_query::QueryPage {
    let input = LedgerQuery {
        project_id: "proj-a".to_string(),
        task: task.map(str::to_string),
        batch: None,
        purpose: LedgerPurposeFilter::All,
        orphan_findings: false,
        archived: false,
        cursor,
        limit,
        json: false,
        actor: None,
    };
    match wefton_review::review::ledger_query::query(&input, std::time::UNIX_EPOCH, store)
        .expect("query")
    {
        LedgerQueryOutcome::Page(page) => page,
        LedgerQueryOutcome::Pending { .. } => panic!("query must page"),
    }
}

fn after_section(bundle: &JsonValue) -> &Vec<JsonValue> {
    let JsonValue::Object(header) = bundle else {
        panic!("bundle object");
    };
    let Some(JsonValue::Object(section)) = header.get("after_completion") else {
        panic!("after-completion section");
    };
    let Some(JsonValue::Array(records)) = section.get("records") else {
        panic!("after-completion records");
    };
    records
}
