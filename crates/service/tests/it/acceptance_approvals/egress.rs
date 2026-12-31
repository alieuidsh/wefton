use super::*;

fn actor(ports: &FakeStatePorts, id: &str, role: &str, status: &str, project: &str) {
    ports
        .store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("role".into(), string(role)),
                    ("status".into(), string(status)),
                    ("projectId".into(), string(project)),
                ]),
            },
        )
        .unwrap();
}

fn pending(ports: &FakeStatePorts, action: &str) {
    seed(ports, "a1", "P", 0, false, action);
    ports
        .store
        .update("approvals", "a1", None, &mut |row| {
            row.fields.insert("decision".into(), string("PENDING"));
            Ok(None)
        })
        .unwrap();
}

/// A lease row for the project: the holder with a far-future expiry is live,
/// with a past expiry it has run out.
fn lease(ports: &FakeStatePorts, project: &str, holder: &str, expires_at: &str) {
    ports
        .store
        .insert(
            "leases",
            &InsertRecord {
                id: project.into(),
                fields: BTreeMap::from([
                    ("leaderId".into(), string(holder)),
                    ("expiresAt".into(), string(expires_at)),
                ]),
            },
        )
        .unwrap();
}

const LIVE: &str = "3000-01-01T00:00:00.000Z";
const PAST: &str = "2000-01-01T00:00:00.000Z";

#[test]
fn egress_decision_and_audit_memory_ports() {
    for principal in ["agent:L", "human:B"] {
        let (store, ports, audit) = fixture();
        actor(&ports, "L", "leader", "IDLE", "P");
        // The deciding agent holds P's live lease; the person needs none.
        lease(&ports, "P", "L", LIVE);
        pending(&ports, "network_egress");
        let result =
            decide_approval(&store, "a1", principal, ApprovalStatus::Approved, t0()).unwrap();
        assert_eq!(result.decided_by.as_deref(), Some(principal));
        let guard = audit.lock().unwrap();
        let JsonValue::Object(event) = &guard.events[0] else {
            panic!("event")
        };
        assert_eq!(event.get("actor"), Some(&string(principal)));
        let JsonValue::Object(data) = &event["data"] else {
            panic!("data")
        };
        assert_eq!(data.get("gate"), Some(&string("B2-egress")));
        assert_eq!(data.get("actor"), Some(&string(principal)));
        assert_eq!(data.get("decision"), Some(&string("APPROVED")));
    }
}

#[test]
fn egress_role_without_a_live_lease_decides_nothing() {
    // A leader-role agent with no live lease is refused, even for egress:
    // the lease is the seat, not the role.
    for action in ["network_egress", "secrets_access"] {
        let (store, ports, _) = fixture();
        actor(&ports, "L", "leader", "IDLE", "P");
        pending(&ports, action);
        let error =
            decide_approval(&store, "a1", "agent:L", ApprovalStatus::Approved, t0()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{action}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("leader_required".into())),
            "{action}"
        );
    }
}

#[test]
fn egress_expired_holder_renews_and_taken_lease_refuses() {
    // A holder whose lease ran out gets leader_lease_expired with the renew
    // command; a former holder whose seat was taken gets leader_required.
    // The gate runs before any state check, so a pending approval refuses
    // with the gate reason on both the decide and the revoke path.
    for (operation, what) in [("decide", "decide"), ("revoke", "revoke")] {
        let (store, ports, _) = fixture();
        actor(&ports, "L", "leader", "IDLE", "P");
        actor(&ports, "M", "leader", "IDLE", "P");
        lease(&ports, "P", "L", PAST);
        pending(&ports, "network_egress");
        let error = if operation == "decide" {
            decide_approval(&store, "a1", "agent:L", ApprovalStatus::Approved, t0()).unwrap_err()
        } else {
            revoke_approval(&store, "a1", "agent:L", t0()).unwrap_err()
        };
        assert_eq!(error.code, ErrorCode::Forbidden, "{what}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("leader_lease_expired".into())),
            "{what}"
        );
        assert!(
            error.message.contains("wefton leader renew"),
            "{what} names the renew command: {}",
            error.message
        );
    }
    let (store, ports, _) = fixture();
    actor(&ports, "L", "leader", "IDLE", "P");
    actor(&ports, "M", "leader", "IDLE", "P");
    lease(&ports, "P", "M", LIVE);
    pending(&ports, "network_egress");
    let error =
        decide_approval(&store, "a1", "agent:L", ApprovalStatus::Approved, t0()).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("leader_required".into())),
        "taken seat"
    );
}

#[test]
fn egress_refuses_nonleaders_and_other_actions_memory_ports() {
    let (store, ports, _) = fixture();
    for (id, role, status, project) in [
        ("W", "worker", "IDLE", "P"),
        ("R", "leader", "RETIRED", "P"),
        ("Q", "leader", "IDLE", "Q"),
        ("L", "leader", "IDLE", "P"),
    ] {
        actor(&ports, id, role, status, project);
    }
    pending(&ports, "network_egress");
    // Deciding stays person-only; a model asks by requesting.
    for principal in [
        "agent:W",
        "agent:R",
        "agent:Q",
        "agent:missing",
        "invalid",
        "model:atlas",
    ] {
        let e =
            decide_approval(&store, "a1", principal, ApprovalStatus::Approved, t0()).unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{principal}");
        assert_eq!(
            e.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_required".into()
            )),
            "{principal}"
        );
    }
    // Other actions wait for the leader now, decided with the real actor:
    // the agent that holds the live lease decides, nobody else.
    lease(&ports, "P", "L", LIVE);
    pending(&ports, "secrets_access");
    let decided = decide_approval(&store, "a1", "agent:L", ApprovalStatus::Approved, t0())
        .expect("the live lease holder decides");
    assert_eq!(decided.decided_by.as_deref(), Some("agent:L"));
}
