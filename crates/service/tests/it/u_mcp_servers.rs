use std::time::UNIX_EPOCH;
use wefton_foundation::core_error::JsonValue;

struct SeedRow {
    id: &'static str,
    project: &'static str,
    name: &'static str,
    transport: &'static str,
    decision: &'static str,
    audit: Option<&'static str>,
    resolved: bool,
}

fn seed_server_row(ports: &wefton_testkit::state::FakeStatePorts, row: SeedRow) {
    use std::collections::BTreeMap;
    let text = |value: &str| JsonValue::String(value.into());
    let mut fields = BTreeMap::from([
        ("projectId".into(), text(row.project)),
        ("name".into(), text(row.name)),
        ("purpose".into(), text("read tickets")),
        ("transport".into(), text(row.transport)),
        ("decision".into(), text(row.decision)),
        ("proposedBy".into(), text("human:owner")),
        ("expiresAt".into(), text("2026-01-01T00:00:00.000Z")),
        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
        ("updatedAt".into(), text("2025-06-01T00:00:00.000Z")),
    ]);
    match row.audit {
        Some(marker) => {
            fields.insert("decisionAudit".into(), text(marker));
        }
        None => {
            fields.insert("decisionAudit".into(), JsonValue::Null);
        }
    }
    if row.resolved {
        fields.insert("resolvedCommand".into(), text("/srv/tool"));
        fields.insert("commandDigest".into(), text(&"ab".repeat(32)));
    }
    ports.store.seed(
        "mcp-servers",
        wefton_state_ports::store::StoredRecord {
            id: row.id.into(),
            version: 0,
            fields,
        },
    );
}

fn core_over(
    ports: std::sync::Arc<wefton_testkit::state::FakeStatePorts>,
) -> wefton_service::intake_core::IntakeCore {
    use std::sync::Arc;
    wefton_service::intake_core::intake_core(
        ports,
        Arc::new(wefton_testkit::agents::FakeAgentService::new()),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    )
}

fn intake_over(
    ports: std::sync::Arc<wefton_testkit::state::FakeStatePorts>,
) -> wefton_service::intake_mcp::IntakeMcp {
    use std::sync::Arc;
    let core = core_over(ports);
    wefton_service::intake_mcp::intake_mcp(core, Arc::new(|| UNIX_EPOCH))
}

fn approved_fixture() -> wefton_service::intake_mcp::IntakeMcp {
    use std::sync::Arc;
    let ports = Arc::new(wefton_testkit::state::FakeStatePorts::new());
    for (id, project, name, transport, decision, audit, resolved) in [
        (
            "s1",
            "project-1",
            "alpha",
            "stdio",
            "APPROVED",
            Some("durable"),
            true,
        ),
        (
            "s2",
            "project-1",
            "hook",
            "http",
            "APPROVED",
            Some("durable"),
            false,
        ),
        (
            "s3",
            "project-1",
            "unresolved",
            "stdio",
            "APPROVED",
            Some("durable"),
            false,
        ),
        (
            "s4",
            "project-1",
            "pending",
            "stdio",
            "APPROVED",
            Some("pending"),
            true,
        ),
        ("s5", "project-1", "draft", "stdio", "PENDING", None, false),
        (
            "s6",
            "project-1",
            "old",
            "stdio",
            "REVOKED",
            Some("durable"),
            true,
        ),
        (
            "s7",
            "project-2",
            "elsewhere",
            "stdio",
            "APPROVED",
            Some("durable"),
            true,
        ),
    ] {
        seed_server_row(
            &ports,
            SeedRow {
                id,
                project,
                name,
                transport,
                decision,
                audit,
                resolved,
            },
        );
    }
    intake_over(ports)
}

fn settled_fixture() -> wefton_service::intake_mcp::IntakeMcp {
    use std::sync::Arc;
    let ports = Arc::new(wefton_testkit::state::FakeStatePorts::new());
    seed_server_row(
        &ports,
        SeedRow {
            id: "s1",
            project: "project-1",
            name: "alpha",
            transport: "stdio",
            decision: "APPROVED",
            audit: Some("durable"),
            resolved: true,
        },
    );
    intake_over(ports)
}

#[test]
fn guarded_decide_runs_its_check_before_the_decision_lands() {
    use std::cell::Cell;
    use std::sync::Arc;
    use wefton_feature_ports::intake::IntakeState;
    use wefton_service::intake_core::IntakeCollection;
    let ports = Arc::new(wefton_testkit::state::FakeStatePorts::new());
    seed_server_row(
        &ports,
        SeedRow {
            id: "b1",
            project: "project-1",
            name: "tickets",
            transport: "stdio",
            decision: "PENDING",
            audit: None,
            resolved: false,
        },
    );
    let core = core_over(ports.clone());
    let seen = Cell::new(false);
    let error = wefton_service::intake_core::decide_intake_guarded(
        &core,
        IntakeCollection::McpServers,
        "b1",
        "human:owner",
        IntakeState::Approved,
        None,
        UNIX_EPOCH,
        |current| {
            assert_eq!(current.id, "b1");
            assert_eq!(current.name, "tickets");
            seen.set(true);
            Err(wefton_foundation::core_error::wefton_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "guard marker",
                &std::collections::BTreeMap::new(),
                &wefton_foundation::redact::held_value_registry(),
            ))
        },
    )
    .unwrap_err();
    assert_eq!(error.message, "guard marker");
    assert!(seen.get(), "the guard ran inside the decision");
    let row = wefton_state_ports::store::StorePort::get(&ports.store, "mcp-servers", "b1")
        .unwrap()
        .expect("the row is still there");
    assert_eq!(
        row.fields.get("decision"),
        Some(&JsonValue::String("PENDING".to_string())),
        "a refused guard lands nothing"
    );
}

#[test]
fn guarded_decide_skips_its_check_once_decided() {
    use std::cell::Cell;
    use std::sync::Arc;
    use wefton_feature_ports::intake::IntakeState;
    use wefton_service::intake_core::IntakeCollection;
    let ports = Arc::new(wefton_testkit::state::FakeStatePorts::new());
    seed_server_row(
        &ports,
        SeedRow {
            id: "a1",
            project: "project-1",
            name: "tickets",
            transport: "stdio",
            decision: "APPROVED",
            audit: Some("durable"),
            resolved: true,
        },
    );
    let core = core_over(ports);
    let seen = Cell::new(false);
    let error = wefton_service::intake_core::decide_intake_guarded(
        &core,
        IntakeCollection::McpServers,
        "a1",
        "human:owner",
        IntakeState::Approved,
        None,
        UNIX_EPOCH,
        |_| {
            seen.set(true);
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidTransition
    );
    assert!(!seen.get(), "no check after the decision stands");
}

#[test]
fn same_name_approved_ignores_only_the_record_itself() {
    let intake = approved_fixture();
    assert!(
        wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "alpha")
            .unwrap()
    );
    assert!(
        wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "hook").unwrap()
    );
    assert!(
        !wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "s1", "alpha")
            .unwrap()
    );
    assert!(
        !wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "nope")
            .unwrap()
    );
    assert!(
        wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "unresolved")
            .unwrap()
    );
    assert!(
        wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "pending")
            .unwrap()
    );
    assert!(
        !wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "draft")
            .unwrap()
    );
    assert!(
        !wefton_service::intake_mcp::same_name_approved(&intake, "project-1", "sX", "old").unwrap()
    );
}

#[test]
fn decide_refuses_second_same_name_while_first_lacks_digest_or_durable_audit() {
    use std::sync::Arc;
    use wefton_feature_ports::intake::IntakeState;
    let ports = Arc::new(wefton_testkit::state::FakeStatePorts::new());
    for (id, name, decision, audit, resolved) in [
        ("s3", "unresolved", "APPROVED", Some("durable"), false),
        ("s3_dup", "unresolved", "PENDING", None, false),
        ("s4", "pending", "APPROVED", Some("pending"), true),
        ("s4_dup", "pending", "PENDING", None, false),
    ] {
        seed_server_row(
            &ports,
            SeedRow {
                id,
                project: "project-1",
                name,
                transport: if id.ends_with("_dup") {
                    "http"
                } else {
                    "stdio"
                },
                decision,
                audit,
                resolved,
            },
        );
    }
    let intake = intake_over(ports);
    for id in ["s3_dup", "s4_dup"] {
        let error = wefton_service::intake_mcp::decide_mcp_server(
            &intake,
            id,
            "human:owner",
            IntakeState::Approved,
            None,
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("name_already_approved".to_string())),
            "{id}: {error:?}"
        );
    }
}

#[test]
fn approved_servers_lists_only_effective_servers_with_their_program() {
    let approved =
        wefton_service::intake_mcp::approved_servers(&approved_fixture(), "project-1").unwrap();
    let names: Vec<&str> = approved
        .iter()
        .map(|record| record.1.name.as_str())
        .collect();
    assert_eq!(names, ["alpha", "hook"]);
    let approved =
        wefton_service::intake_mcp::approved_servers(&approved_fixture(), "project-2").unwrap();
    assert_eq!(approved.len(), 1);
    assert_eq!(approved[0].1.name, "elsewhere");
}

#[test]
fn replay_with_no_pending_mcp_decision_replays_nothing() {
    let replayed = wefton_service::intake_mcp::replay_mcp_decisions(
        &settled_fixture(),
        "project-1",
        "human:owner",
    )
    .unwrap();
    assert_eq!(replayed.project_id, "project-1");
    assert!(replayed.replayed.is_empty());
    for (project, actor, reason) in [
        ("", "human:owner", "project_id_invalid"),
        ("project-1", "", "actor_invalid"),
    ] {
        let error =
            wefton_service::intake_mcp::replay_mcp_decisions(&settled_fixture(), project, actor)
                .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.to_string())),
            "{project:?} {actor:?}"
        );
    }
}
