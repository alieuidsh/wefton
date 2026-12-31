use wefton_contracts::activity_event::activity_poll_interval;
use wefton_contracts::platform_records;
use wefton_contracts::proto_vocab::{self, ApprovalDecision, DeliveryState, DeliveryTransition};
use wefton_contracts::steer::matches_active_turn;
use wefton_contracts::turn_contract::default_turn_timeouts;

#[test]
fn p6_poll_interval_cases() {
    for (name, idle, expected_ms) in [
        ("p6_poll_interval_is_quarter_of_idle_ms", Some(2000), 500),
        ("p6_poll_interval_below_floor_clamps_to_10ms", Some(20), 10),
        ("p6_poll_interval_at_floor_boundary_is_10ms", Some(40), 10),
        (
            "p6_poll_interval_at_ceiling_boundary_is_5000ms",
            Some(20000),
            5000,
        ),
        (
            "p6_poll_interval_above_ceiling_clamps_to_5000ms",
            Some(600000),
            5000,
        ),
        (
            "p6_poll_interval_floors_fractional_quarter",
            Some(2003),
            500,
        ),
        (
            "p6_poll_interval_absent_idle_uses_reference_default",
            None,
            2500,
        ),
        ("p6_poll_interval_zero_idle_clamps_not_default", Some(0), 10),
        ("edge_poll_interval_above_floor_unclamped", Some(400), 100),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        assert_eq!(
            activity_poll_interval(idle),
            std::time::Duration::from_millis(expected_ms),
            "{name}"
        );
    }
}

#[test]
fn f20_schema_version_is_1_0() {
    assert_eq!(proto_vocab::schema_version(), "1.0");
}

fn state_rank(state: &DeliveryState) -> u8 {
    match state {
        DeliveryState::Queued => 0,
        DeliveryState::Routed => 1,
        DeliveryState::Injected => 2,
        DeliveryState::Acknowledged => 3,
        DeliveryState::Failed => 4,
        DeliveryState::Expired => 5,
        DeliveryState::Withdrawn => 6,
    }
}

fn sorted_edges() -> Vec<(u8, u8)> {
    let mut edges: Vec<(u8, u8)> = proto_vocab::delivery_transitions()
        .iter()
        .map(|edge| (state_rank(&edge.from), state_rank(&edge.to)))
        .collect();
    edges.sort();
    edges
}

#[test]
fn f20_delivery_transitions_exact_edge_set() {
    let expected = vec![
        DeliveryTransition {
            from: DeliveryState::Queued,
            to: DeliveryState::Routed,
        },
        DeliveryTransition {
            from: DeliveryState::Queued,
            to: DeliveryState::Failed,
        },
        DeliveryTransition {
            from: DeliveryState::Queued,
            to: DeliveryState::Expired,
        },
        DeliveryTransition {
            from: DeliveryState::Queued,
            to: DeliveryState::Withdrawn,
        },
        DeliveryTransition {
            from: DeliveryState::Routed,
            to: DeliveryState::Injected,
        },
        DeliveryTransition {
            from: DeliveryState::Routed,
            to: DeliveryState::Failed,
        },
        DeliveryTransition {
            from: DeliveryState::Routed,
            to: DeliveryState::Expired,
        },
        DeliveryTransition {
            from: DeliveryState::Routed,
            to: DeliveryState::Withdrawn,
        },
        DeliveryTransition {
            from: DeliveryState::Injected,
            to: DeliveryState::Acknowledged,
        },
        DeliveryTransition {
            from: DeliveryState::Injected,
            to: DeliveryState::Failed,
        },
        DeliveryTransition {
            from: DeliveryState::Injected,
            to: DeliveryState::Queued,
        },
    ];
    let mut want: Vec<(u8, u8)> = expected
        .iter()
        .map(|edge| (state_rank(&edge.from), state_rank(&edge.to)))
        .collect();
    want.sort();
    assert_eq!(sorted_edges(), want);
    assert_eq!(sorted_edges().len(), 11);
}

#[test]
fn f20_delivery_states_equal_transition_keys_and_targets() {
    let mut named = vec![];
    for edge in proto_vocab::delivery_transitions() {
        for state in [edge.from, edge.to] {
            let rank = state_rank(&state);
            if !named.contains(&rank) {
                named.push(rank);
            }
        }
    }
    named.sort();
    assert_eq!(named, vec![0, 1, 2, 3, 4, 5, 6]);
}

#[test]
fn f20_terminal_delivery_states_have_no_outgoing_edge() {
    let edges = proto_vocab::delivery_transitions();
    assert_eq!(edges.len(), 11);
    for edge in edges {
        assert_ne!(
            edge.from,
            DeliveryState::Acknowledged,
            "Acknowledged must have no outgoing edge"
        );
        assert_ne!(
            edge.from,
            DeliveryState::Failed,
            "Failed must have no outgoing edge"
        );
        assert_ne!(
            edge.from,
            DeliveryState::Expired,
            "Expired must have no outgoing edge"
        );
        assert_ne!(
            edge.from,
            DeliveryState::Withdrawn,
            "Withdrawn must have no outgoing edge"
        );
    }
}

fn approval_decision_label(decision: &ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::Pending => "pending",
        ApprovalDecision::Approved => "approved",
        ApprovalDecision::Denied => "denied",
        ApprovalDecision::Expired => "expired",
    }
}

#[test]
fn f20_approval_decisions_closed_set() {
    assert_eq!(
        vec![
            approval_decision_label(&ApprovalDecision::Pending),
            approval_decision_label(&ApprovalDecision::Approved),
            approval_decision_label(&ApprovalDecision::Denied),
            approval_decision_label(&ApprovalDecision::Expired),
        ],
        vec!["pending", "approved", "denied", "expired"]
    );
}

#[test]
fn t6_matches_active_turn_equal_ids() {
    assert!(matches_active_turn(Some("t1"), Some("t1")));
}

#[test]
fn t6_mismatched_turn_is_not_match() {
    assert!(!matches_active_turn(Some("t-old"), Some("t-new")));
}

#[test]
fn t6_no_turn_in_flight_is_not_match() {
    assert!(!matches_active_turn(Some("t1"), None));
}

#[test]
fn t6_absent_expected_turn_is_not_match() {
    assert!(!matches_active_turn(None, Some("t1")));
}

#[test]
fn t6_absent_expected_and_no_turn_is_not_match() {
    assert!(!matches_active_turn(None, None));
}

#[test]
fn edge_expected_empty_matches_active_empty() {
    assert!(matches_active_turn(Some(""), Some("")));
}

#[test]
fn edge_expected_whitespace_matches_active_whitespace() {
    assert!(matches_active_turn(Some(" "), Some(" ")));
}

#[test]
fn edge_expected_nonascii_matches_active_nonascii() {
    assert!(matches_active_turn(Some("t\u{fc}n-1"), Some("t\u{fc}n-1")));
}

#[test]
fn edge_active_empty_matches_expected_empty() {
    assert!(matches_active_turn(Some(""), Some("")));
}

#[test]
fn edge_active_whitespace_matches_expected_whitespace() {
    assert!(matches_active_turn(Some(" "), Some(" ")));
}

#[test]
fn edge_active_nonascii_matches_expected_nonascii() {
    assert!(matches_active_turn(Some("t\u{fc}n-1"), Some("t\u{fc}n-1")));
}

#[test]
fn turn_default_timeouts_reference_values() {
    let timeouts = default_turn_timeouts();
    assert_eq!(timeouts.idle_ms, 600000);
    assert_eq!(timeouts.tool_ms, 3600000);
    assert_eq!(timeouts.total_ms, 21600000);
    assert_eq!(timeouts.first_event_ms, 120000);
}

#[test]
fn if2_interface_revision_is_s15_if_2() {
    assert_eq!(platform_records::interface_revision(), "S15-IF-2");
}

#[test]
fn if2_platform_schema_version_is_1() {
    assert_eq!(platform_records::schema_version(), 1u32);
}

mod spawn_request_parent_tree {
    use wefton_contracts::platform_policy_records::{
        EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
        NetworkMode, NetworkPolicy,
    };
    use wefton_contracts::platform_records::{
        BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
    };
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, WorkIdentity,
    };

    fn scope() -> PlatformScope {
        PlatformScope {
            os: "linux".to_string(),
            user_identity: "user-fixture".to_string(),
            data_dir_identity: "data-fixture".to_string(),
            project_id: Some("project-fixture".to_string()),
        }
    }

    fn deadline(operation_id: &str) -> PlatformDeadline {
        PlatformDeadline {
            operation_id: operation_id.to_string(),
            phase: "fixture".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        }
    }

    fn tree(tree_id: &str) -> ProcessTreeIdentity {
        ProcessTreeIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-tree-fixture".to_string(),
            scope: scope(),
            reason_code: "reason-tree-fixture".to_string(),
            tree_id: tree_id.to_string(),
            work_identity_ref: "work-ref-fixture".to_string(),
            owner_epoch: 1,
            boot_identity: "boot-fixture".to_string(),
            root_pid: 4242,
            root_start_identity: "start-fixture".to_string(),
            supervision_ref: "supervision-fixture".to_string(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: "evidence-fixture".to_string(),
            lifecycle_claim_ref: "claim-fixture".to_string(),
            backend_invocation_id: "invocation-fixture".to_string(),
            launch_version_ref: "version-ref-fixture".to_string(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        }
    }

    fn work() -> WorkIdentity {
        WorkIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-spawn-1".to_string(),
            scope: scope(),
            reason_code: "reason-spawn-1".to_string(),
            project_id: "project-fixture".to_string(),
            agent_id: "agent-fixture".to_string(),
            run_id: "run-fixture".to_string(),
            session_id: "session-fixture".to_string(),
            turn_id: None,
            attempt_id: "attempt-spawn-1".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "openai.codex".to_string(),
            mode: "fixture".to_string(),
            context_identity_ref: "context-fixture".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        }
    }

    fn version() -> LaunchVersionIdentity {
        LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-spawn-1".to_string(),
            scope: scope(),
            reason_code: "reason-spawn-1".to_string(),
            runtime_id: "openai.codex".to_string(),
            mode: "fixture".to_string(),
            install_id: "install-fixture".to_string(),
            selected_version: "0.0.0-fixture".to_string(),
            artifact_identity: "artifact-fixture".to_string(),
            canonical_executable_identity: "executable-fixture".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-fixture".to_string(),
            capability_record_ref: "capability-fixture".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-fixture".to_string(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        }
    }

    fn lease() -> InstallationLease {
        InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-spawn-1".to_string(),
            scope: scope(),
            reason_code: "reason-spawn-1".to_string(),
            lease_id: "lease-fixture".to_string(),
            runtime_id: "openai.codex".to_string(),
            install_id: "install-fixture".to_string(),
            version_identity_ref: "version-ref-fixture".to_string(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-fixture".to_string(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease-fixture".to_string(),
        }
    }

    fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy {
        EffectivePolicy {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-spawn-1".to_string(),
            scope: scope(),
            reason_code: "reason-spawn-1".to_string(),
            actor_ref: "actor-fixture".to_string(),
            authorization_revision: 1,
            policy_revision: 1,
            role: "worker".to_string(),
            work_access: "read-write".to_string(),
            approved_root_identities,
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-fixture".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in-fixture".to_string(),
            install_identity: "install-fixture".to_string(),
            env_name_allowlist: Vec::new(),
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::None,
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: std::collections::BTreeMap::new(),
            stop_intent_revision: 0,
        }
    }

    fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest {
        BackendSpawnRequest {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-spawn-1".to_string(),
            scope: scope(),
            reason_code: "reason-spawn-1".to_string(),
            work: work(),
            parent_tree: None,
            version: version(),
            lease: lease(),
            policy: policy(approved_root_identities),
            profile_ref: "profile-fixture".to_string(),
            runtime_id: "openai.codex".to_string(),
            mode: "fixture".to_string(),
            argv_template_ref: "argv-fixture".to_string(),
            transient_input_ref: "input-fixture".to_string(),
            deadline: deadline("op-spawn-1"),
            cancel_ref: "cancel-fixture".to_string(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        }
    }

    #[test]
    fn spawn_request_retains_optional_parent_tree() {
        let none = spawn_request(Vec::new());
        assert_eq!(none.parent_tree, None);

        let parent = tree("parent-tree");
        let some = BackendSpawnRequest {
            parent_tree: Some(parent.clone()),
            ..none
        };
        assert_eq!(some.parent_tree, Some(parent));
    }
}

#[test]
fn usage_reading_capability_key_has_exact_text_and_bytes() {
    let key = wefton_contracts::usage_records::usage_reading_capability_key();
    assert_eq!(key, "usage-reading");
    assert_eq!(
        key.as_bytes(),
        &[
            0x75, 0x73, 0x61, 0x67, 0x65, 0x2d, 0x72, 0x65, 0x61, 0x64, 0x69, 0x6e, 0x67
        ]
    );
}
