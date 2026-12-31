use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::StoredRecord;
#[path = "agent_registry/fakes.rs"]
mod agent_registry_fakes;
use agent_registry_fakes::{FakeClock, FakePorts};

const AGENT: &str = "agent_00000000000000000000000000000001";
const OTHER: &str = "agent_00000000000000000000000000000002";
const PROJECT: &str = "proj_00000000000000000000000000000001";
fn text(s: &str) -> JsonValue {
    JsonValue::String(s.to_string())
}
fn obj(entries: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect(),
    )
}
fn registry(ports: Arc<FakePorts>) -> wefton_agents::agent_registry::AgentRegistry {
    wefton_agents::agent_registry::agent_registry(ports, Arc::new(FakeClock::new(0)))
}
fn fixtures() -> Arc<FakePorts> {
    let ports = Arc::new(FakePorts::new());
    ports.store.seed(
        "projects",
        StoredRecord {
            id: PROJECT.to_string(),
            version: 1,
            fields: BTreeMap::new(),
        },
    );
    let mut fields = BTreeMap::new();
    for (k, v) in [
        ("projectId", PROJECT),
        ("name", "Ada"),
        ("role", "worker"),
        ("status", "IDLE"),
        ("createdAt", "2020-01-01T00:00:00Z"),
    ] {
        fields.insert(k.to_string(), text(v));
    }
    ports.store.seed(
        "agents",
        StoredRecord {
            id: AGENT.to_string(),
            version: 1,
            fields,
        },
    );
    ports
}
fn base() -> JsonValue {
    obj(&[
        ("id", text(AGENT)),
        ("projectId", text(PROJECT)),
        ("name", text("Ada")),
        ("role", text("worker")),
        ("status", text("IDLE")),
        ("createdAt", text("2020-01-01T00:00:00Z")),
        ("version", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("currentTurn", JsonValue::Null),
    ])
}

#[test]
fn projection_get_exact_and_id_guard() {
    let service = registry(fixtures());
    assert!(
        service.get_agent(AGENT).expect("get") == base(),
        "full agent projection"
    );
    for id in ["a", OTHER] {
        let error = service.get_agent(id).expect_err("missing");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message == "agent not found", "agent error message");
        assert!(error.details.get("id") == Some(&text(id)), "requested id");
        assert!(!error.details.contains_key("reason"));
    }
}

#[test]
fn projection_list_filters_and_status_priority() {
    let service = registry(fixtures());
    let mut expected = match base() {
        JsonValue::Object(o) => o,
        _ => BTreeMap::new(),
    };
    expected.insert("sharedWorktreeWith".to_string(), JsonValue::Array(vec![]));
    expected.insert("lastActivityAt".to_string(), JsonValue::Null);
    expected.insert("activeSession".to_string(), text("unknown"));
    let rows = service
        .list_agent_rows(PROJECT, None, None, false)
        .expect("list");
    assert!(rows == vec![JsonValue::Object(expected)], "list projection");
    assert!(
        service
            .list_agent_rows(PROJECT, Some("BUSY"), None, false)
            .expect("busy")
            .is_empty()
    );
    assert!(
        service
            .list_agent_rows(PROJECT, None, Some("reviewer"), false)
            .expect("reviewer")
            .is_empty()
    );
    assert_eq!(
        service
            .list_agent_rows(PROJECT, Some("IDLE"), Some("worker"), false)
            .expect("worker")
            .len(),
        1
    );
    let error = service
        .list_agent_rows(
            "proj_00000000000000000000000000000002",
            Some("INVALID"),
            None,
            false,
        )
        .expect_err("bad status");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.details.get("reason") == Some(&text("status_invalid")),
        "reason"
    );
    assert!(
        error.details.get("status") == Some(&text("INVALID")),
        "status"
    );
}

#[test]
fn projection_refs_exact_and_missing() {
    let ports = fixtures();
    let mut fields = BTreeMap::new();
    fields.insert("projectId".to_string(), text(PROJECT));
    fields.insert(
        "refs".to_string(),
        JsonValue::Array(vec![obj(&[
            ("agentId", text(OTHER)),
            ("alias", text("src")),
        ])]),
    );
    ports.store.seed(
        "agents",
        StoredRecord {
            id: AGENT.to_string(),
            version: 1,
            fields,
        },
    );
    let service = registry(ports);
    let expected = obj(&[
        ("agentId", text(OTHER)),
        ("alias", text("src")),
        ("name", JsonValue::Null),
        ("worktree", JsonValue::Null),
        ("status", text("MISSING")),
    ]);
    assert!(
        service.get_agent_refs(AGENT).expect("refs") == vec![expected],
        "reference projection"
    );
    assert_eq!(
        service.get_agent_refs(OTHER).expect_err("missing").code,
        ErrorCode::NotFound
    );
}

#[test]
fn projection_inspect_exact_and_limit_priority() {
    let service = registry(fixtures());
    let expected = obj(&[
        ("agent", base()),
        ("currentTurn", JsonValue::Null),
        ("parent", JsonValue::Null),
        ("children", JsonValue::Array(vec![])),
        ("worktree", JsonValue::Null),
        ("recentMessages", JsonValue::Array(vec![])),
        ("recentAudit", JsonValue::Array(vec![])),
        ("inboxOpen", JsonValue::Number(JsonNumber::Unsigned(0))),
        ("runtimeSession", JsonValue::Null),
    ]);
    assert!(
        service.inspect_agent(AGENT, 1).expect("inspect") == expected,
        "inspection projection"
    );
    for limit in [0, 101] {
        assert_eq!(
            service
                .inspect_agent(OTHER, limit)
                .expect_err("invalid limit")
                .code,
            ErrorCode::InvalidInput
        );
    }
    assert_eq!(
        service.inspect_agent(OTHER, 1).expect_err("missing").code,
        ErrorCode::NotFound
    );
}

#[test]
fn projection_list_sorting_and_hidden_review() {
    let ports = fixtures();
    for (id, role, name, purpose, created) in [
        (
            "agent_00000000000000000000000000000003",
            "reviewer",
            "auto-review-1",
            "one-shot review",
            "2020-01-01T00:00:00Z",
        ),
        (
            "agent_00000000000000000000000000000004",
            "worker",
            "Early",
            "",
            "2019-01-01T00:00:00Z",
        ),
    ] {
        let mut fields = BTreeMap::new();
        for (key, val) in [
            ("projectId", PROJECT),
            ("role", role),
            ("name", name),
            ("purpose", purpose),
            ("createdAt", created),
            ("status", "IDLE"),
        ] {
            fields.insert(key.to_string(), text(val));
        }
        ports.store.seed(
            "agents",
            StoredRecord {
                id: id.to_string(),
                version: 1,
                fields,
            },
        );
    }
    let service = registry(ports);
    let visible = service
        .list_agent_rows(PROJECT, None, None, false)
        .expect("visible");
    assert_eq!(visible.len(), 2);
    assert!(
        matches!(&visible[0], JsonValue::Object(row) if row.get("name") == Some(&text("Early"))),
        "earlier row first"
    );
    let all = service
        .list_agent_rows(PROJECT, None, None, true)
        .expect("all");
    assert_eq!(all.len(), 3);
    assert!(
        matches!(&all[1], JsonValue::Object(row) if row.get("id") == Some(&text(AGENT))),
        "first equal timestamp id"
    );
    assert!(
        matches!(&all[2], JsonValue::Object(row) if row.get("id") == Some(&text("agent_00000000000000000000000000000003"))),
        "second equal timestamp id"
    );
}

#[test]
fn projection_inspect_limits_messages_and_audit() {
    let ports = fixtures();
    for seq in 1..=2 {
        let mut fields = BTreeMap::new();
        for (key, val) in [
            ("project_id", PROJECT),
            ("from", "sender"),
            ("to", AGENT),
            ("type", "INFO"),
            ("delivery_state", "QUEUED"),
        ] {
            fields.insert(key.to_string(), text(val));
        }
        fields.insert(
            "seq".to_string(),
            JsonValue::Number(JsonNumber::Signed(seq)),
        );
        ports.store.seed(
            "messages",
            StoredRecord {
                id: format!("msg-{seq}"),
                version: 1,
                fields,
            },
        );
        ports.seed_audit(wefton_state_ports::audit::AuditRecord {
            seq: seq as u64,
            ts: UNIX_EPOCH + Duration::from_secs(seq as u64),
            actor: format!("agent:{AGENT}"),
            action: "message.send".to_string(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        });
    }
    let value = registry(ports).inspect_agent(AGENT, 1).expect("inspect");
    assert!(
        matches!(&value, JsonValue::Object(_)),
        "inspection must be object"
    );
    if let JsonValue::Object(row) = value {
        assert!(
            row.get("inboxOpen") == Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
            "inbox count"
        );
        assert!(
            matches!(row.get("recentMessages"), Some(JsonValue::Array(items)) if items.len() == 1 && matches!(&items[0], JsonValue::Object(m) if m.get("id") == Some(&text("msg-2")))),
            "newest message"
        );
        assert!(
            matches!(row.get("recentAudit"), Some(JsonValue::Array(items)) if items.len() == 1 && matches!(&items[0], JsonValue::Object(a) if a.get("seq") == Some(&JsonValue::Number(JsonNumber::Unsigned(2))))),
            "newest audit"
        );
    }
}

#[test]
fn projection_busy_turn_peers_and_session() {
    use wefton_state_ports::store::StorePort;
    let ports = fixtures();
    let mut ada = ports
        .store
        .get("agents", AGENT)
        .expect("read")
        .expect("agent");
    let raw_turn = obj(&[
        ("turnId", text("turn")),
        ("startedAt", text("2020-01-01T00:00:00Z")),
    ]);
    ada.fields.insert("status".to_string(), text("BUSY"));
    ada.fields
        .insert("worktree".to_string(), text("/work/shared"));
    ada.fields
        .insert("currentTurn".to_string(), raw_turn.clone());
    ports.store.seed("agents", ada);
    let mut peer_fields = BTreeMap::new();
    for (key, val) in [
        ("projectId", PROJECT),
        ("name", "Peer"),
        ("role", "reviewer"),
        ("status", "IDLE"),
        ("createdAt", "2020-01-01T00:00:00Z"),
        ("worktree", "/work/shared"),
    ] {
        peer_fields.insert(key.to_string(), text(val));
    }
    ports.store.seed(
        "agents",
        StoredRecord {
            id: OTHER.to_string(),
            version: 1,
            fields: peer_fields,
        },
    );
    let mut session = BTreeMap::new();
    session.insert("transport".to_string(), text("mock"));
    session.insert("model".to_string(), text("test-model"));
    ports.store.seed(
        "runtime-sessions",
        StoredRecord {
            id: AGENT.to_string(),
            version: 1,
            fields: session,
        },
    );
    let service = registry(ports);
    let get = service.get_agent(AGENT).expect("get");
    assert!(
        matches!(&get, JsonValue::Object(map) if map.get("currentTurn") == Some(&raw_turn)),
        "get preserves stored turn"
    );
    let viewed_turn = obj(&[
        ("turnId", text("turn")),
        ("startedAt", text("2020-01-01T00:00:00Z")),
        ("lastEventAt", text("2020-01-01T00:00:00Z")),
    ]);
    let rows = service
        .list_agent_rows(PROJECT, None, None, true)
        .expect("list");
    let JsonValue::Object(row) = &rows[0] else {
        panic!("row shape")
    };
    assert!(
        row.get("currentTurn") == Some(&viewed_turn),
        "list normalizes turn"
    );
    assert!(
        row.get("sharedWorktreeWith")
            == Some(&JsonValue::Array(vec![obj(&[
                ("agentId", text(OTHER)),
                ("name", text("Peer"))
            ])])),
        "peer projection"
    );
    assert!(
        row.get("warningReason") == Some(&text("shared_worktree")),
        "warning reason"
    );
    assert!(
        row.get("warning")
            == Some(&text(
                "Shares the worktree with Peer. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention."
            )),
        "warning text"
    );
    let inspect = service.inspect_agent(AGENT, 10).expect("inspect");
    let JsonValue::Object(inspect) = inspect else {
        panic!("inspect shape")
    };
    assert!(
        inspect.get("currentTurn") == Some(&viewed_turn),
        "inspect normalizes turn"
    );
    let expected_session = obj(&[
        ("transport", text("mock")),
        ("pluginVersion", JsonValue::Null),
        ("model", text("test-model")),
        ("effort", JsonValue::Null),
        ("writeAccess", JsonValue::Null),
        ("cwd", JsonValue::Null),
        ("createdAt", JsonValue::Null),
        ("updatedAt", JsonValue::Null),
    ]);
    assert!(
        inspect.get("runtimeSession") == Some(&expected_session),
        "session projection"
    );
}

#[test]
fn projection_errors_and_limit_bounds() {
    let service = registry(fixtures());
    for id in ["", "  ", "a", OTHER] {
        for error in [
            service.get_agent(id).expect_err("missing"),
            service.get_agent_refs(id).expect_err("missing"),
            service.inspect_agent(id, 1).expect_err("missing"),
        ] {
            assert_eq!(error.code, ErrorCode::NotFound);
            assert!(error.message == "agent not found", "agent error message");
            assert_eq!(error.details.len(), 1);
            assert!(error.details.get("id") == Some(&text(id)), "requested id");
            assert!(!error.details.contains_key("reason"));
        }
    }
    for limit in [0, 101] {
        let error = service.inspect_agent(OTHER, limit).expect_err("bad limit");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message == "limit must be an integer in [1, 100]",
            "limit message"
        );
        assert!(error.details.is_empty(), "no details");
    }
    let at_one = service.inspect_agent(AGENT, 1).expect("limit 1");
    for limit in [2, 99, 100] {
        assert!(
            service.inspect_agent(AGENT, limit).expect("valid limit") == at_one,
            "valid limit yields identical empty inspection"
        );
    }
    let error = service
        .list_agent_rows(
            "proj_00000000000000000000000000000002",
            Some("INVALID"),
            None,
            false,
        )
        .expect_err("bad status first");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "status must be IDLE, BUSY or RETIRED (reason: status_invalid)",
        "status message"
    );
    assert_eq!(error.details.len(), 2);
    assert!(
        error.details.get("reason") == Some(&text("status_invalid")),
        "reason"
    );
    assert!(
        error.details.get("status") == Some(&text("INVALID")),
        "status"
    );
    for status in ["", "  ", "nobody", "雪"] {
        let error = service
            .list_agent_rows(PROJECT, Some(status), None, false)
            .expect_err("invalid status");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.details.get("status") == Some(&text(status)),
            "invalid status value"
        );
    }
    for role in ["", "  ", "nobody", "雪"] {
        assert!(
            service
                .list_agent_rows(PROJECT, None, Some(role), false)
                .expect("role filter")
                .is_empty(),
            "unknown role has no matches"
        );
    }
    for id in ["", "  ", "a", "雪", "proj_00000000000000000000000000000002"] {
        let error = service
            .list_agent_rows(id, None, None, false)
            .expect_err("missing project");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(
            error.message == "project not found",
            "project error message"
        );
        assert_eq!(error.details.len(), 1);
        assert!(error.details.get("id") == Some(&text(id)), "requested id");
        assert!(!error.details.contains_key("reason"));
    }
}

#[test]
fn projection_foreign_project_excludes_peer() {
    use wefton_state_ports::store::StorePort;
    let ports = fixtures();
    let mut subject = ports
        .store
        .get("agents", AGENT)
        .expect("read")
        .expect("subject");
    subject.fields.insert(
        "refs".to_string(),
        JsonValue::Array(vec![obj(&[
            ("agentId", text(OTHER)),
            ("alias", text("foreign")),
        ])]),
    );
    ports.store.seed("agents", subject);
    let mut fields = BTreeMap::new();
    fields.insert(
        "projectId".to_string(),
        text("proj_00000000000000000000000000000002"),
    );
    fields.insert("name".to_string(), text("Foreign"));
    fields.insert("status".to_string(), text("IDLE"));
    ports.store.seed(
        "agents",
        StoredRecord {
            id: OTHER.to_string(),
            version: 1,
            fields,
        },
    );
    let rows = registry(ports).get_agent_refs(AGENT).expect("refs");
    let expected = obj(&[
        ("agentId", text(OTHER)),
        ("alias", text("foreign")),
        ("name", JsonValue::Null),
        ("worktree", JsonValue::Null),
        ("status", text("MISSING")),
    ]);
    assert!(rows == vec![expected], "foreign target is not projected");
}

struct MillisClock(u64);
impl wefton_execution_ports::clock::ClockPort for MillisClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.0)
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "clock reconcile unavailable".to_string(),
            details: BTreeMap::new(),
        })
    }
}
fn lease_fixture_iso(ms: u64) -> &'static str {
    match ms {
        0 => "1970-01-01T00:00:00.000Z",
        1_709_251_199_999 => "2024-02-29T23:59:59.999Z",
        1_794_531_723_004 => "2026-11-13T01:02:03.004Z",
        1_794_531_725_006 => "2026-11-13T01:02:05.006Z",
        _ => "invalid fixture instant",
    }
}
fn lease_seed(ports: &FakePorts, acquired_ms: Option<u64>, expires_ms: u64, actor: Option<&str>) {
    let mut fields = BTreeMap::new();
    fields.insert("leaderId".to_string(), text(AGENT));
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    fields.insert("expiresAt".to_string(), text(lease_fixture_iso(expires_ms)));
    if let Some(ms) = acquired_ms {
        fields.insert("acquiredAt".to_string(), text(lease_fixture_iso(ms)));
    }
    if let Some(actor) = actor {
        fields.insert("actor".to_string(), text(actor));
    }
    ports.store.seed(
        "leases",
        StoredRecord {
            id: PROJECT.to_string(),
            version: 1,
            fields,
        },
    );
}
fn millis_registry(
    ports: Arc<FakePorts>,
    now_ms: u64,
) -> wefton_agents::agent_registry::AgentRegistry {
    wefton_agents::agent_registry::agent_registry(ports, Arc::new(MillisClock(now_ms)))
}
fn expected_lease(
    acquired: JsonValue,
    expires: &str,
    actor: &str,
    seconds: u64,
    state: &str,
) -> JsonValue {
    obj(&[
        ("projectId", text(PROJECT)),
        ("holderAgentId", text(AGENT)),
        ("holderActor", text(actor)),
        ("epoch", JsonValue::Number(JsonNumber::Unsigned(2))),
        ("acquiredAt", acquired),
        ("expiresAt", text(expires)),
        (
            "remainingSeconds",
            JsonValue::Number(JsonNumber::Unsigned(seconds)),
        ),
        ("state", text(state)),
    ])
}

#[test]
fn projection_leader_none_exact() {
    let service = registry(fixtures());
    let expected = obj(&[
        ("projectId", text(PROJECT)),
        ("holderAgentId", JsonValue::Null),
        ("holderActor", JsonValue::Null),
        ("epoch", JsonValue::Null),
        ("acquiredAt", JsonValue::Null),
        ("expiresAt", JsonValue::Null),
        (
            "remainingSeconds",
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
        ("state", text("none")),
    ]);
    assert!(
        service.leader_status(PROJECT).expect("no lease") == expected,
        "no lease projection"
    );
}

#[test]
fn projection_leader_milliseconds_and_expiry() {
    let ports = fixtures();
    lease_seed(
        &ports,
        Some(1_794_531_723_004),
        1_794_531_725_006,
        Some("human:owner"),
    );
    let expected = expected_lease(
        text("2026-11-13T01:02:03.004Z"),
        "2026-11-13T01:02:05.006Z",
        "human:owner",
        2,
        "live",
    );
    assert!(
        millis_registry(ports.clone(), 1_794_531_724_005)
            .leader_status(PROJECT)
            .expect("1001ms")
            == expected,
        "1001ms projection"
    );
    let expected = expected_lease(
        text("2026-11-13T01:02:03.004Z"),
        "2026-11-13T01:02:05.006Z",
        "human:owner",
        1,
        "live",
    );
    assert!(
        millis_registry(ports.clone(), 1_794_531_724_006)
            .leader_status(PROJECT)
            .expect("1000ms")
            == expected,
        "1000ms projection"
    );
    let expected = expected_lease(
        text("2026-11-13T01:02:03.004Z"),
        "2026-11-13T01:02:05.006Z",
        "human:owner",
        0,
        "expired",
    );
    assert!(
        millis_registry(ports, 1_794_531_725_006)
            .leader_status(PROJECT)
            .expect("expired")
            == expected,
        "expired projection"
    );
}

#[test]
fn projection_leader_epoch_leap_and_absent_acquisition() {
    let ports = fixtures();
    lease_seed(&ports, Some(0), 1_709_251_199_999, Some("human:owner"));
    let expected = expected_lease(
        text("1970-01-01T00:00:00.000Z"),
        "2024-02-29T23:59:59.999Z",
        "human:owner",
        0,
        "expired",
    );
    assert!(
        millis_registry(ports.clone(), 1_709_251_199_999)
            .leader_status(PROJECT)
            .expect("epoch and leap")
            == expected,
        "epoch and leap projection"
    );
    lease_seed(&ports, None, 1_794_531_725_006, None);
    let expected = expected_lease(
        JsonValue::Null,
        "2026-11-13T01:02:05.006Z",
        "agent:agent_00000000000000000000000000000001",
        1,
        "live",
    );
    assert!(
        millis_registry(ports, 1_794_531_724_006)
            .leader_status(PROJECT)
            .expect("missing acquisition")
            == expected,
        "missing acquisition projection"
    );
}

#[test]
fn projection_leader_missing_projects() {
    let service = registry(fixtures());
    for id in ["", "  ", "a", "雪", "proj_00000000000000000000000000000002"] {
        let error = service.leader_status(id).expect_err("missing project");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message == "project not found", "project message");
        assert_eq!(error.details.len(), 1);
        assert!(
            error.details.get("id") == Some(&text(id)),
            "requested project id"
        );
        assert!(!error.details.contains_key("reason"));
    }
}

#[test]
fn projection_value_equality_respects_keys_nulls_and_array_order() {
    let first = obj(&[
        ("a", JsonValue::Null),
        ("b", JsonValue::Array(vec![text("one"), text("two")])),
    ]);
    let reordered = obj(&[
        ("b", JsonValue::Array(vec![text("one"), text("two")])),
        ("a", JsonValue::Null),
    ]);
    let missing = obj(&[("b", JsonValue::Array(vec![text("one"), text("two")]))]);
    let extra = obj(&[
        ("a", JsonValue::Null),
        ("b", JsonValue::Array(vec![text("one"), text("two")])),
        ("c", JsonValue::Null),
    ]);
    let wrong_null = obj(&[
        ("a", text("value")),
        ("b", JsonValue::Array(vec![text("one"), text("two")])),
    ]);
    let reversed = obj(&[
        ("a", JsonValue::Null),
        ("b", JsonValue::Array(vec![text("two"), text("one")])),
    ]);
    assert!(first == reordered, "object order is not normative");
    assert!(first != missing, "missing key differs");
    assert!(first != extra, "extra key differs");
    assert!(first != wrong_null, "wrong null differs");
    assert!(first != reversed, "array order remains normative");
}

#[test]
fn projection_list_preserves_activity_source() {
    use wefton_state_ports::store::StorePort;
    let ports = fixtures();
    let mut subject = ports
        .store
        .get("agents", AGENT)
        .expect("read")
        .expect("agent");
    let turn = obj(&[
        ("turnId", text("turn")),
        ("lastEventAt", text("2020-01-01T00:00:00Z")),
    ]);
    subject.fields.insert("status".to_string(), text("BUSY"));
    subject
        .fields
        .insert("currentTurn".to_string(), turn.clone());
    ports.store.seed("agents", subject);
    let service = registry(ports.clone());
    let mut expected = match base() {
        JsonValue::Object(fields) => fields,
        _ => BTreeMap::new(),
    };
    expected.insert("status".to_string(), text("BUSY"));
    expected.insert("currentTurn".to_string(), turn);
    expected.insert("sharedWorktreeWith".to_string(), JsonValue::Array(vec![]));
    expected.insert("lastActivityAt".to_string(), text("2020-01-01T00:00:00Z"));
    expected.insert("activeSession".to_string(), text("unknown"));
    assert!(
        service
            .list_agent_rows(PROJECT, None, None, false)
            .expect("list")
            == vec![JsonValue::Object(expected.clone())],
        "turn source is preserved"
    );
    ports.seed_audit(wefton_state_ports::audit::AuditRecord {
        seq: 1,
        ts: UNIX_EPOCH + Duration::from_secs(1_577_836_800),
        actor: format!("agent:{AGENT}"),
        action: "message.send".to_string(),
        scope: JsonValue::Null,
        correlation_id: JsonValue::Null,
        data: JsonValue::Null,
        prev_hash: String::new(),
        hash: String::new(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    });
    expected.insert(
        "lastActivityAt".to_string(),
        text("2020-01-01T00:00:00.000Z"),
    );
    assert!(
        service
            .list_agent_rows(PROJECT, None, None, false)
            .expect("list")
            == vec![JsonValue::Object(expected)],
        "audit wins an equal timestamp"
    );
}

#[test]
fn projection_distinct_worktrees_are_not_peers() {
    use wefton_state_ports::store::StorePort;
    let ports = fixtures();
    let (first_path, second_path) = if cfg!(target_os = "windows") {
        ("C:/work/first", "C:/work/second")
    } else {
        (r"/work/a\b", "/work/a/b")
    };
    let mut first = ports
        .store
        .get("agents", AGENT)
        .expect("read")
        .expect("agent");
    first
        .fields
        .insert("worktree".to_string(), text(first_path));
    ports.store.seed("agents", first);
    let mut second = BTreeMap::new();
    for (key, value) in [
        ("projectId", PROJECT),
        ("name", "Peer"),
        ("role", "worker"),
        ("status", "IDLE"),
        ("createdAt", "2020-01-01T00:00:00Z"),
        ("worktree", second_path),
    ] {
        second.insert(key.to_string(), text(value));
    }
    ports.store.seed(
        "agents",
        StoredRecord {
            id: OTHER.to_string(),
            version: 1,
            fields: second,
        },
    );
    let mut first_expected = match base() {
        JsonValue::Object(fields) => fields,
        _ => BTreeMap::new(),
    };
    first_expected.insert("worktree".to_string(), text(first_path));
    first_expected.insert("sharedWorktreeWith".to_string(), JsonValue::Array(vec![]));
    first_expected.insert("lastActivityAt".to_string(), JsonValue::Null);
    first_expected.insert("activeSession".to_string(), text("unknown"));
    let second_expected = obj(&[
        ("id", text(OTHER)),
        ("projectId", text(PROJECT)),
        ("name", text("Peer")),
        ("role", text("worker")),
        ("status", text("IDLE")),
        ("createdAt", text("2020-01-01T00:00:00Z")),
        ("worktree", text(second_path)),
        ("version", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("currentTurn", JsonValue::Null),
        ("sharedWorktreeWith", JsonValue::Array(vec![])),
        ("lastActivityAt", JsonValue::Null),
        ("activeSession", text("unknown")),
    ]);
    assert!(
        registry(ports)
            .list_agent_rows(PROJECT, None, None, true)
            .expect("list")
            == vec![JsonValue::Object(first_expected), second_expected],
        "distinct resolved paths have no peers or warnings"
    );
}

#[test]
fn e36_inspect_runtime_session_js_form() {
    let ports = Arc::new(FakePorts::new());
    agent_registry_fakes::put_project(&ports, "proj-a", "alpha");
    let read_agent = agent_registry_fakes::base_agent(
        "agent_000000000000000000000000000081",
        "proj-a",
        1_700_000_081,
    );
    let null_agent = agent_registry_fakes::base_agent(
        "agent_000000000000000000000000000082",
        "proj-a",
        1_700_000_082,
    );
    agent_registry_fakes::put_agent(&ports, &read_agent);
    agent_registry_fakes::put_agent(&ports, &null_agent);

    let mut read_fields = BTreeMap::new();
    read_fields.insert("transport".to_string(), text("cli"));
    read_fields.insert("runtimeSessionId".to_string(), text("s1"));
    read_fields.insert("pluginVersion".to_string(), text("1"));
    read_fields.insert("model".to_string(), JsonValue::Null);
    read_fields.insert("effort".to_string(), JsonValue::Null);
    read_fields.insert("writeAccess".to_string(), text("read"));
    read_fields.insert("cwd".to_string(), text("/work"));
    read_fields.insert("instructionsDigest".to_string(), text("abc"));
    read_fields.insert("updatedAt".to_string(), text("2026-11-13T04:00:00.000Z"));
    ports.store.seed(
        "runtime-sessions",
        StoredRecord {
            id: read_agent.id.clone(),
            version: 1,
            fields: read_fields,
        },
    );

    let mut null_fields = BTreeMap::new();
    null_fields.insert("transport".to_string(), text("cli"));
    null_fields.insert("runtimeSessionId".to_string(), text("s1"));
    null_fields.insert("pluginVersion".to_string(), text("1"));
    null_fields.insert("model".to_string(), JsonValue::Null);
    null_fields.insert("effort".to_string(), JsonValue::Null);
    null_fields.insert("writeAccess".to_string(), JsonValue::Null);
    null_fields.insert("cwd".to_string(), text("/work"));
    null_fields.insert("instructionsDigest".to_string(), text("abc"));
    null_fields.insert("updatedAt".to_string(), text("2026-11-13T04:00:00.000Z"));
    ports.store.seed(
        "runtime-sessions",
        StoredRecord {
            id: null_agent.id.clone(),
            version: 1,
            fields: null_fields,
        },
    );

    let registry = agent_registry_fakes::registry_of(ports.clone());
    let read_view = wefton_agents::agent_registry::inspect_agent(&registry, &read_agent.id, 2)
        .expect("inspected")
        .runtime_session
        .expect("session shown");
    assert_eq!(
        read_view.write_access,
        Some(wefton_execution_ports::transport::RuntimeWriteAccess::Read)
    );
    assert_eq!(read_view.transport, Some("cli".to_string()));
    assert_eq!(read_view.plugin_version, Some("1".to_string()));
    assert_eq!(read_view.model, None);
    assert_eq!(read_view.effort, None);
    assert_eq!(read_view.cwd, Some("/work".to_string()));
    assert_eq!(
        read_view.updated_at,
        Some(UNIX_EPOCH + Duration::from_secs(1_794_542_400))
    );
    let null_view = wefton_agents::agent_registry::inspect_agent(&registry, &null_agent.id, 2)
        .expect("inspected")
        .runtime_session
        .expect("session shown");
    assert_eq!(null_view.write_access, None);
    assert_eq!(null_view.transport, Some("cli".to_string()));
    assert_eq!(null_view.plugin_version, Some("1".to_string()));
    assert_eq!(null_view.model, None);
    assert_eq!(null_view.effort, None);
    assert_eq!(null_view.cwd, Some("/work".to_string()));
    assert_eq!(
        null_view.updated_at,
        Some(UNIX_EPOCH + Duration::from_secs(1_794_542_400))
    );
}
