use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::StoredRecord;

#[path = "agent_registry/fakes.rs"]
mod agent_registry_fakes;
use agent_registry_fakes::{FakePorts, base_agent, encode_agent, put_agent, registry_of, sys_secs};

fn fixture() -> AgentRecord {
    let mut agent = base_agent("agent-epoch", "proj-a", 1_700_000_000);
    agent.status = AgentStatus::Busy;
    agent.current_turn = Some(CurrentTurn {
        turn_id: "turn".into(),
        session_id: "session".into(),
        message_id: "message".into(),
        started_at: sys_secs(1_700_000_001),
        last_event_at: None,
        write: true,
        run_id: None,
        owner_epoch: None,
    });
    agent
}

fn decoded(value: Option<JsonValue>) -> Option<CurrentTurn> {
    let ports = Arc::new(FakePorts::new());
    let agent = fixture();
    let mut stored = encode_agent(&agent);
    let Some(JsonValue::Object(turn)) = stored.fields.get_mut("currentTurn") else {
        panic!("turn object")
    };
    if let Some(value) = value {
        turn.insert("ownerEpoch".into(), value);
    }
    ports.store.seed("agents", stored);
    let registry = registry_of(ports);
    wefton_agents::agent_registry::get_agent(&registry, &agent.id)
        .expect("agent")
        .current_turn
}

#[test]
fn epoch_table() {
    struct Case {
        name: &'static str,
        kind: u8,
        text: &'static str,
        epoch: Option<&'static str>,
    }
    const CASES: &[Case] = &[
        Case {
            name: "epoch_absent",
            kind: 0,
            text: "",
            epoch: None,
        },
        Case {
            name: "epoch_null",
            kind: 1,
            text: "",
            epoch: None,
        },
        Case {
            name: "epoch_nonstring",
            kind: 2,
            text: "",
            epoch: None,
        },
        Case {
            name: "epoch_empty",
            kind: 3,
            text: "",
            epoch: None,
        },
        Case {
            name: "epoch_whitespace",
            kind: 3,
            text: " ",
            epoch: None,
        },
        Case {
            name: "epoch_unicode",
            kind: 3,
            text: "runner:１:0",
            epoch: None,
        },
        Case {
            name: "epoch_extra",
            kind: 3,
            text: "runner:1:0:1",
            epoch: None,
        },
        Case {
            name: "epoch_zero_pid",
            kind: 3,
            text: "runner:0:0",
            epoch: None,
        },
        Case {
            name: "epoch_leading_zero",
            kind: 3,
            text: "runner:01:0",
            epoch: None,
        },
        Case {
            name: "epoch_overflow",
            kind: 3,
            text: "runner:4294967296:0",
            epoch: None,
        },
        Case {
            name: "epoch_sign",
            kind: 3,
            text: "runner:1:+0",
            epoch: None,
        },
        Case {
            name: "epoch_suffix",
            kind: 3,
            text: "runner:1:0x",
            epoch: None,
        },
        Case {
            name: "epoch_start_overflow",
            kind: 3,
            text: "runner:1:18446744073709551616",
            epoch: None,
        },
        Case {
            name: "epoch_start_leading_zero",
            kind: 3,
            text: "runner:1:00",
            epoch: None,
        },
        Case {
            name: "epoch_bad_prefix",
            kind: 3,
            text: "Runner:1:0",
            epoch: None,
        },
        Case {
            name: "epoch_pid_below",
            kind: 3,
            text: "runner:0:0",
            epoch: None,
        },
        Case {
            name: "epoch_valid",
            kind: 3,
            text: "runner:4100:1794528000000",
            epoch: Some("runner:4100:1794528000000"),
        },
        Case {
            name: "epoch_minimum",
            kind: 3,
            text: "runner:1:0",
            epoch: Some("runner:1:0"),
        },
        Case {
            name: "epoch_pid_at",
            kind: 3,
            text: "runner:1:0",
            epoch: Some("runner:1:0"),
        },
        Case {
            name: "epoch_pid_above",
            kind: 3,
            text: "runner:2:0",
            epoch: Some("runner:2:0"),
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let mut expected = fixture().current_turn;
        expected.as_mut().expect("turn").owner_epoch = case.epoch.map(|s| s.to_string());
        let input = match case.kind {
            0 => None,
            1 => Some(JsonValue::Null),
            2 => Some(JsonValue::Bool(true)),
            _ => Some(JsonValue::String(case.text.into())),
        };
        assert!(
            decoded(input) == expected,
            "case {}: whole decoded turn",
            case.name
        );
    }
}

#[test]
fn epoch_round_trip_views() {
    let ports = Arc::new(FakePorts::new());
    let mut agent = fixture();
    agent.current_turn.as_mut().expect("turn").owner_epoch =
        Some("runner:4294967295:18446744073709551615".into());
    put_agent(&ports, &agent);
    let registry = registry_of(ports);
    let found = wefton_agents::agent_registry::get_agent(&registry, &agent.id).expect("agent");
    assert!(
        found.current_turn == agent.current_turn,
        "get preserves stored turn"
    );
    let mut view = agent.current_turn.clone();
    view.as_mut().expect("turn").last_event_at = Some(sys_secs(1_700_000_001));
    let inspected =
        wefton_agents::agent_registry::inspect_agent(&registry, &agent.id, 10).expect("inspect");
    assert!(
        inspected.current_turn == view,
        "inspection preserves epoch and normalizes last event"
    );
    assert!(
        inspected.agent.current_turn == view,
        "inspection agent preserves epoch"
    );
}
