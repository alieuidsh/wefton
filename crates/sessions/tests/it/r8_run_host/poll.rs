use super::*;

fn insert_queued(rig: &Rig, id: &str, seq: u64, kind: &str) {
    let string = |s: &str| JsonValue::String(s.into());
    rig.state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("from".into(), string("leader")),
                    ("to".into(), string("a1")),
                    ("type".into(), string("SAY")),
                    ("delivery_state".into(), string("QUEUED")),
                    ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
                    (
                        "body".into(),
                        JsonValue::Object([("kind".into(), string(kind))].into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn poll_request() -> SessionHostRequest {
    let mut request = step_request("human:test");
    request.once = false;
    request.max_hops = Some(2);
    request
}

fn poll_rig(acquire_limit: usize) -> Rig {
    let rig = rig();
    rig.locks.lock().unwrap().acquire_limit = Some(acquire_limit);
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [(
                    "runtimePluginId".into(),
                    JsonValue::String("openai.codex".into()),
                )]
                .into(),
            },
        )
        .unwrap();
    rig
}

#[test]
fn only_the_next_queued_followup_keeps_the_hop_open() {
    for (ordinary_seq, followup_seq, keep_open) in [(2, 3, false), (3, 2, true)] {
        let rig = poll_rig(1);
        insert_queued(&rig, "ordinary", ordinary_seq, "work");
        insert_queued(&rig, "followup", followup_seq, "loopguard_followup");

        let error = rig.session.run_host(&poll_request()).unwrap_err();
        assert_eq!(reason(&error), Some("too_many_poll_attempts"));
        assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
        assert_eq!(rig.transport.drained.lock().unwrap().is_empty(), keep_open);
    }
}

#[test]
fn unavailable_poll_message_consumes_a_hop_attempt() {
    let rig = poll_rig(2);
    // The Store view still sees the message, but the routing service does not.
    insert_queued(&rig, "unavailable", 2, "work");

    rig.session.run_host(&poll_request()).unwrap();
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    assert_eq!(rig.locks.lock().unwrap().acquired, 2);
}
