use super::*;
use wefton_contracts::stall_zero::{DispatchPhase, EndClass};
use wefton_state_ports::{
    leader_inbox,
    stall_zero::{DispatchLedger, MODEL_RETIREMENT_HOLD},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Catalogue {
    Offered,
    Follower,
    FollowerLow,
    FollowerGone,
    Gone,
    Unreadable,
    Restored,
}

impl Catalogue {
    fn signed(self) -> bool {
        matches!(
            self,
            Self::Follower | Self::FollowerLow | Self::FollowerGone
        )
    }

    fn switches(self) -> bool {
        matches!(self, Self::Follower | Self::FollowerLow)
    }

    fn held(self) -> bool {
        matches!(self, Self::Gone | Self::FollowerGone)
    }

    fn effort(self) -> &'static str {
        if self == Self::FollowerLow {
            "low"
        } else {
            "high"
        }
    }

    fn changes(self) -> usize {
        match self {
            Self::Offered | Self::Unreadable => 0,
            Self::Restored => 2,
            _ => 1,
        }
    }
}

const RUNTIMES: [(&str, &str, &str); 3] = [
    (CODEX, CODEX_TOP, CODEX_MODEL),
    (MUSE, MUSE_TOP, MUSE_MODEL),
    (COPILOT, COPILOT_MODEL, COPILOT_FOLLOWER),
];

#[test]
fn real_iso_tierflag_offered_model_keeps_the_pin() {
    retirement(Catalogue::Offered);
}

#[test]
fn real_iso_tierflag_rvq4_follower_lacks_effort() {
    retirement(Catalogue::FollowerLow);
}

#[test]
fn real_iso_tierflag_rvq4_follower_is_gone_too() {
    retirement(Catalogue::FollowerGone);
}

#[test]
fn real_iso_tierflag_returned_pin_releases_the_original_request() {
    retirement(Catalogue::Restored);
}

#[test]
fn real_iso_tierflag_rvq4_ask_after_the_pin_dropped() {
    let rig = Rig::with_retirement_fixtures(true, Some(true));
    let original = catalogue(&rig);
    for (runtime, pin, follower) in RUNTIMES {
        let slug = runtime.split('.').next_back().unwrap();
        let seat = rig.spawn_seat(&format!("{slug}-ask"), "worker", runtime, pin, "high");
        replace_catalogue(
            &rig,
            changed_catalogue(&original, Catalogue::Follower, runtime, pin, follower),
        );
        let request = enqueue(&rig, &seat, &format!("{slug}-ask"));
        assert_eq!(
            rig.agent_record(&seat).fields["modelId"],
            s(follower),
            "{runtime}"
        );
        rig.with_project_store(|store| check_queue(store, &request, true));
        run_session(&rig, &seat, true);
        check(&rig, Catalogue::Follower, &seat, pin, follower, &request);
        replace_catalogue(&rig, original.clone());
    }
}

#[test]
fn real_iso_tierflag_rvq_dropped_pin_with_follower() {
    retirement(Catalogue::Follower);
}

#[test]
fn real_iso_tierflag_dropped_pin_holds_the_same_request() {
    retirement(Catalogue::Gone);
}

#[test]
fn real_iso_tierflag_unreadable_model_list_keeps_the_pin() {
    retirement(Catalogue::Unreadable);
}

fn retirement(catalogue: Catalogue) {
    let rig = Rig::with_retirement_fixtures(true, Some(catalogue.signed()));
    for (runtime, old, follower) in RUNTIMES {
        exercise_runtime(&rig, catalogue, runtime, old, follower);
    }
}

#[test]
fn real_iso_tierflag_message_send_and_dispatch_use_the_follower() {
    let rig = Rig::with_retirement_fixtures(true, Some(true));
    let message_seat = rig.spawn_seat("message-retired", "worker", CODEX, CODEX_TOP, "high");
    let dispatch_seat = rig.spawn_seat("dispatch-retired", "worker", CODEX, CODEX_TOP, "high");
    let original = catalogue(&rig);
    replace_catalogue(
        &rig,
        changed_catalogue(
            &original,
            Catalogue::FollowerLow,
            CODEX,
            CODEX_TOP,
            CODEX_MODEL,
        ),
    );
    let message = rig.ok(&[
        "message",
        "send",
        &message_seat,
        "A turn for the retired model",
        "--project",
        PROJECT,
        "--actor",
        &rig.lead_actor(),
        "--json",
    ]);
    let message = extract_id(&message, "msg_");
    let task = rig.create_and_run_dispatcher(
        "DISPATCH: seat dispatch-retired; tier T1; review full; reviewer any",
        Some("T1"),
    );
    rig.with_project_store(|store| {
        let task = store.get("tasks", &task).unwrap().unwrap();
        assert_eq!(task.fields["assignee"], s(&dispatch_seat));
    });
    assert_eq!(
        rig.agent_record(&dispatch_seat).fields["modelId"],
        s(CODEX_MODEL)
    );
    run_runner(&rig);
    rig.with_project_store(|store| {
        check_queue(
            store,
            &QueuedRequest {
                tag: "message send".into(),
                dispatch: None,
                message,
                hold: None,
            },
            false,
        );
    });
    assert_eq!(
        rig.agent_record(&message_seat).fields["modelId"],
        s(CODEX_MODEL)
    );
    assert_eq!(rig.agent_record(&message_seat).fields["effort"], s("low"));
}

#[test]
fn real_iso_tierflag_review_assign_keeps_the_request_queued_on_hold() {
    let rig = Rig::with_retirement_fixtures(true, Some(false));
    let worker = rig.spawn_seat("reported-worker", "worker", CODEX, CODEX_MODEL, "high");
    let reviewer = rig.spawn_seat("retired-reviewer", "reviewer", MUSE, MUSE_TOP, "high");
    let task = "task_7e1f1a60000000000000000000000005";
    rig.with_project_store(|store| {
        let worker_row = store.get("agents", &worker).unwrap().unwrap();
        put(
            store,
            "tasks",
            task,
            [
                ("projectId", s(PROJECT)),
                ("assignedBase", worker_row.fields["base"].clone()),
                ("assignee", s(&worker)),
                ("state", s("REPORTED")),
                ("creator", s(&rig.lead)),
                ("description", s("test a model retirement on assignment")),
                ("summary", s("ready for review")),
                ("reportRevision", num(1)),
            ],
        );
    });
    let original = catalogue(&rig);
    replace_catalogue(
        &rig,
        changed_catalogue(&original, Catalogue::Gone, MUSE, MUSE_TOP, MUSE_MODEL),
    );
    let output = rig.ok(&[
        "review",
        "assign",
        task,
        "--project",
        PROJECT,
        "--actor",
        &rig.lead_actor(),
        "--reviewer",
        &reviewer,
        "--json",
    ]);
    assert!(
        output.contains("modelHold") && output.contains("agent set-model"),
        "{output}"
    );
    rig.with_project_store(|store| {
        let task = store.get("tasks", task).unwrap().unwrap();
        assert_eq!(task.fields["reviewerAgentId"], s(&reviewer));
        let JsonValue::String(message) = &task.fields["reviewRequestMessageId"] else {
            panic!("{task:?}")
        };
        let message = store.get("messages", message).unwrap().unwrap();
        assert_eq!(message.fields["delivery_state"], s("QUEUED"));
        let (notices, _) = leader_inbox::peek(store, PROJECT);
        assert_eq!(
            notices
                .iter()
                .filter(|notice| notice.agent == reviewer && notice.kind == "model_refusal")
                .count(),
            1
        );
    });
}

fn catalogue(rig: &Rig) -> JsonValue {
    rig.with_root_store(|store| {
        let policy = store.get("model-policy", "policy").unwrap().unwrap();
        policy.fields["catalog"].clone()
    })
}

fn changed_catalogue(
    original: &JsonValue,
    case: Catalogue,
    runtime: &str,
    pin: &str,
    follower: &str,
) -> JsonValue {
    if case == Catalogue::Unreadable {
        return JsonValue::Null;
    }
    let mut changed = original.clone();
    if case != Catalogue::Offered
        && let JsonValue::Array(rows) = &mut changed
    {
        let matches_model = |entry: &JsonValue, model: &str| {
            matches!(entry, JsonValue::Object(fields)
                if fields.get("cli") == Some(&s(runtime)) && fields.get("model") == Some(&s(model)))
        };
        if case != Catalogue::FollowerGone {
            rows.retain(|entry| !matches_model(entry, pin));
        }
        for entry in rows {
            if case == Catalogue::FollowerGone
                && matches_model(entry, pin)
                && let JsonValue::Object(row) = entry
            {
                row.insert("available".into(), JsonValue::Bool(false));
            }
            if matches_model(entry, follower)
                && let JsonValue::Object(row) = entry
            {
                match case {
                    Catalogue::FollowerLow => {
                        row.insert("efforts".into(), JsonValue::Array(vec![s("low")]));
                    }
                    Catalogue::FollowerGone => {
                        row.insert("available".into(), JsonValue::Bool(false));
                    }
                    _ => {}
                }
            }
        }
    }
    changed
}

fn run_session(rig: &Rig, seat: &str, starts: bool) {
    let result = rig.cmd(&[
        "session",
        "run",
        "--agent",
        seat,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
    ]);
    assert_session_start(result, seat, starts);
}

#[track_caller]
fn assert_session_start((ok, out): (bool, String), seat: &str, starts: bool) {
    assert_eq!(ok, starts, "{seat}: {out}");
    if !starts {
        assert!(
            out.contains("model_retirement_hold") && out.contains("agent set-model"),
            "{out}"
        );
    }
}

fn run_runner(rig: &Rig) {
    rig.ok(&[
        "runner",
        "run",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
    ]);
}

fn exercise_runtime(rig: &Rig, case: Catalogue, runtime: &str, old: &str, follower: &str) {
    let slug = runtime.split('.').next_back().unwrap();
    let spawn = |entry| rig.spawn_seat(&format!("{slug}-{entry}"), "worker", runtime, old, "high");
    let direct = spawn("direct");
    let runner = spawn("runner");
    let ask = spawn("late-ask");
    let direct_request = enqueue(rig, &direct, &format!("{slug}-direct"));
    let runner_request = enqueue(rig, &runner, &format!("{slug}-runner"));
    if case.signed() && runtime == CODEX {
        rig.ok(&[
            "agent",
            "set-model",
            &rig.disp,
            "--project",
            PROJECT,
            "--actor",
            &rig.lead_actor(),
            "--model",
            CODEX_LIGHT,
            "--effort",
            "low",
        ]);
    }
    let original = catalogue(rig);
    replace_catalogue(
        rig,
        changed_catalogue(&original, case, runtime, old, follower),
    );

    let before_restore = if case == Catalogue::Restored {
        Catalogue::Gone
    } else {
        case
    };
    let held = before_restore.held();
    run_session(rig, &direct, !held);
    check(rig, before_restore, &direct, old, follower, &direct_request);
    let ask_request = enqueue_with_run(rig, &ask, &format!("{slug}-late-ask"), held);
    assert_eq!(ask_request.hold.is_some(), held, "{runtime} {case:?}");
    rig.with_project_store(|store| check_queue(store, &ask_request, true));
    if held {
        assert!(
            ask_request
                .hold
                .as_deref()
                .unwrap()
                .contains("agent set-model")
        );
    }
    if !held {
        run_session(rig, &ask, true);
    }
    check(rig, before_restore, &ask, old, follower, &ask_request);

    // The pack uses the same prediction before the direct turn can
    // update its seat. It names the model and level that would run.
    rig.create_and_run_dispatcher("RETURN: roster checked", Some("T1"));
    let pack = rig.pack_text();
    let line = pack.lines().find(|line| line.contains(&runner)).unwrap();
    if held {
        assert!(
            line.contains("CANNOT") && line.contains("agent set-model"),
            "{line}"
        );
    } else {
        let model = if case.switches() { follower } else { old };
        assert!(
            line.contains("CAN START")
                && line.contains(model)
                && line.contains(&format!("level={}", case.effort())),
            "{line}"
        );
    }
    run_runner(rig);
    check(rig, before_restore, &runner, old, follower, &runner_request);
    if held {
        run_runner(rig);
        check(rig, before_restore, &runner, old, follower, &runner_request);
    }
    if case == Catalogue::Restored {
        replace_catalogue(rig, original.clone());
        run_session(rig, &direct, true);
        run_session(rig, &ask, true);
        run_runner(rig);
        check(rig, case, &ask, old, follower, &ask_request);
        check(rig, case, &direct, old, follower, &direct_request);
        check(rig, case, &runner, old, follower, &runner_request);
    }
    if case == Catalogue::Gone && runtime == CODEX {
        let command = rig.with_project_store(|store| {
            let (notices, _) = leader_inbox::peek(store, PROJECT);
            let notice = notices
                .iter()
                .find(|notice| notice.agent == direct && notice.kind == "model_refusal")
                .unwrap();
            notice.text.split('`').nth(1).unwrap().to_owned()
        });
        assert!(command.contains("--effort high"), "{command}");
        let (ok, out) = rig.run_printed_shell(&command);
        assert!(ok, "{command}: {out}");
        assert_eq!(rig.agent_record(&direct).fields["effort"], s("high"));
        run_session(rig, &direct, true);
        rig.with_project_store(|store| check_queue(store, &direct_request, false));
    }
    replace_catalogue(rig, original);
}

fn replace_catalogue(rig: &Rig, replacement: JsonValue) {
    rig.with_root_store(|store| {
        store
            .update("model-policy", "policy", None, &mut |row| {
                row.fields.insert("catalog".into(), replacement.clone());
                Ok(None)
            })
            .unwrap();
    });
}

struct QueuedRequest {
    tag: String,
    dispatch: Option<String>,
    message: String,
    hold: Option<String>,
}

fn enqueue(rig: &Rig, agent: &str, tag: &str) -> QueuedRequest {
    enqueue_with_run(rig, agent, tag, false)
}

fn enqueue_with_run(rig: &Rig, agent: &str, tag: &str, inline: bool) -> QueuedRequest {
    let brief = rig.root.join(format!("retirement-{tag}.md"));
    fs::write(
        &brief,
        "goal: reply to the request\nacceptance: reply received\nconstraints: local only\n",
    )
    .unwrap();
    let actor = rig.lead_actor();
    let task = rig.ok(&[
        "task",
        "create",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--request-id",
        tag,
        "--brief-file",
        brief.to_str().unwrap(),
    ]);
    let task = extract_id(&task, "task_");
    let mut args = vec![
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        agent,
        "--task",
        &task,
    ];
    if inline {
        args.push("--run");
    }
    let asked = rig.ok(&args);
    let receipt: serde_json::Value = asked
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no ask receipt: {asked}"));
    let dispatch = receipt["dispatchId"].as_str().map(str::to_owned);
    let message = rig.with_project_store(|store| {
        let messages = store
            .list("messages", &|row| {
                row.fields.get("task_id") == Some(&s(&task))
                    && row.fields.get("to") == Some(&s(agent))
                    && row.fields.get("delivery_state") == Some(&s("QUEUED"))
            })
            .unwrap();
        let [message] = messages.as_slice() else {
            panic!("expected one queued request for {tag}: {messages:?}");
        };
        message.id.clone()
    });
    QueuedRequest {
        tag: tag.into(),
        dispatch,
        message,
        hold: receipt["modelHold"].as_str().map(str::to_owned),
    }
}

fn check(
    rig: &Rig,
    catalogue: Catalogue,
    seat: &str,
    old: &str,
    follower: &str,
    request: &QueuedRequest,
) {
    rig.with_project_store(|store| {
        let agent = store.get("agents", seat).unwrap().unwrap();
        let expected = if catalogue.switches() { follower } else { old };
        assert_eq!(agent.fields["modelId"], s(expected), "{catalogue:?} {seat}");
        assert_eq!(
            agent.fields["effort"],
            s(catalogue.effort()),
            "{catalogue:?} {seat}"
        );
        let held = catalogue.held();
        assert_eq!(
            agent.fields.contains_key(MODEL_RETIREMENT_HOLD),
            held,
            "{agent:?}"
        );
        if catalogue.switches() {
            assert_eq!(agent.fields["retiredModelId"], s(old));
        }
        let (notices, _) = leader_inbox::peek(store, PROJECT);
        let notices: Vec<_> = notices
            .iter()
            .filter(|notice| {
                notice.agent == seat
                    && matches!(
                        notice.kind.as_str(),
                        "model_fallback" | "model_refusal" | "model_restored"
                    )
            })
            .collect();
        assert_eq!(notices.len(), catalogue.changes(), "{notices:?}");
        if catalogue.switches() {
            let notice = &notices[0].text;
            assert!(notice.contains(&format!("{old} (effort high)")), "{notice}");
            assert!(
                notice.contains(&format!("{follower} (effort {})", catalogue.effort())),
                "{notice}"
            );
        }
        if held {
            assert!(notices[0].text.contains("agent set-model"), "{notices:?}");
        } else {
            assert!(
                store
                    .list(wefton_feature_ports::launch_judge::RUN_RECORDS, &|row| {
                        row.fields.get("agentId") == Some(&s(seat))
                            && row.fields.get("model") == Some(&s(expected))
                            && row.fields.get("effort") == Some(&s(catalogue.effort()))
                    })
                    .is_ok_and(|rows| !rows.is_empty()),
                "{} {seat} did not launch {expected} at {}, waiting={:?}, pause={:?}",
                request.tag,
                catalogue.effort(),
                store.get("runner-waiting", &format!("{PROJECT}:{seat}")),
                store.get("runner-wake-pauses", &request.message)
            );
        }
        check_queue(store, request, held);
    });
}

fn check_queue(store: &dyn StorePort, queued: &QueuedRequest, held: bool) {
    let request = store.get("messages", &queued.message).unwrap().unwrap();
    if held {
        assert_eq!(request.fields["delivery_state"], s("QUEUED"));
    } else {
        assert_eq!(
            request.fields["delivery_state"],
            s("ACKNOWLEDGED"),
            "{}: {request:?}",
            queued.tag
        );
    }
    if let Some(dispatch) = &queued.dispatch {
        let ledger = DispatchLedger::new(store, PROJECT);
        let row = ledger.read_liveness_snapshot(dispatch).unwrap().unwrap();
        assert_eq!(
            row.dispatch.message_id.as_deref(),
            Some(queued.message.as_str())
        );
        if held {
            assert_eq!(row.dispatch.phase, DispatchPhase::Queued, "{row:?}");
            assert!(ledger.end(dispatch).unwrap().is_none());
        } else {
            let end = ledger
                .end(dispatch)
                .unwrap()
                .unwrap_or_else(|| panic!("{row:?}"));
            assert_eq!(end.evidence.class, EndClass::Done, "{end:?}");
        }
    }
}

#[test]
fn tierflag_census_of_model_and_effort_refusals() {
    use std::io::Read as _;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let vocabulary = [
        "\"model_unknown\"",
        "\"effort_not_in_model\"",
        "\"effort_not_supported\"",
        "choose_for_agent(",
        "check_manifest_choice(",
        "answer_dated(",
    ];
    // An added use needs review as either a new-seat or explicit edit check,
    // a transport check, or a caller of the existing seat decision.
    let expected = std::collections::BTreeMap::from([
        ("crates/agents/src/agent_lifecycle/spawn.rs", 1),
        ("crates/agents/src/agent_lifecycle/spawn_model.rs", 1),
        ("crates/agents/src/agent_lifecycle/spawn_parts.rs", 5),
        ("crates/contracts/src/launch_answer.rs", 25),
        ("crates/model-rules/src/choice/manual_validate.rs", 1),
        ("crates/model-rules/src/model_policy.rs", 2),
        ("crates/models/src/catalog_service.rs", 1),
        ("crates/models/src/explain.rs", 1),
        ("crates/session-rules/src/launch_conditions.rs", 6),
        // +2: the seat check rewords a typed-but-never-listed model from
        // gone to unknown (caller of the existing seat decision).
        ("crates/sessions/src/session_command/model_check.rs", 11),
        (
            "crates/sessions/src/session_command/stall_dispatch/finish.rs",
            1,
        ),
        ("crates/transports/src/acp_config.rs", 1),
        ("crates/transports/src/acp_launch.rs", 3),
        // The unpinned route checks the dated catalogue and handles its effort refusal.
        // A model named without --runtime is remapped across every vendor's
        // list (LIVEFIND3): one hit is that vendor, several name them, none
        // names the nearest names instead of the one judging list.
        ("crates/wefton/src/app_entry/dispatch_choice.rs", 8),
        ("crates/wefton/src/app_entry/n01_ask.rs", 2),
        ("crates/wefton/src/app_entry/runtime_factories.rs", 1),
        ("crates/wefton/src/app_entry/spawn_preflight.rs", 5),
        ("crates/wefton/src/dispatch_command/catalog.rs", 1),
    ])
    .into_iter()
    .map(|(path, entries)| (path.to_owned(), entries))
    .collect::<std::collections::BTreeMap<_, _>>();
    let mut seen = std::collections::BTreeMap::new();
    let mut directories = Vec::new();
    for (index, entry) in fs::read_dir(root.join("crates"))
        .unwrap()
        .take(1025)
        .enumerate()
    {
        assert!(index < 1024, "crate census limit");
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            directories.push(src);
        }
    }
    for _ in 0..10_000 {
        let Some(directory) = directories.pop() else {
            break;
        };
        for (index, entry) in fs::read_dir(directory).unwrap().take(4097).enumerate() {
            assert!(index < 4096, "source census limit");
            let entry = entry.unwrap();
            let file_type = entry.file_type().unwrap();
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            if file_type.is_dir() && name != "tests" {
                directories.push(path);
            } else if file_type.is_file() && name.ends_with(".rs") && !name.ends_with("_tests.rs") {
                let mut source = String::new();
                fs::File::open(&path)
                    .unwrap()
                    .take(1_048_577)
                    .read_to_string(&mut source)
                    .unwrap();
                assert!(source.len() <= 1_048_576, "source too large: {path:?}");
                let entries = vocabulary
                    .iter()
                    .map(|token| source.matches(token).count())
                    .sum::<usize>();
                if entries != 0 {
                    seen.insert(
                        path.strip_prefix(&root).unwrap().to_str().unwrap().into(),
                        entries,
                    );
                }
            }
        }
    }
    assert!(directories.is_empty(), "source directory census limit");
    assert_eq!(
        seen, expected,
        "review new model and effort refusal callers"
    );
    let ask = include_str!("../../../src/app_entry/n01_ask.rs");
    assert!(
        ask.find("sessions.seat_model(").unwrap()
            < ask.find("dispatch_choice::choose_for_agent(").unwrap()
    );
    let host = include_str!("../../../../sessions/src/session_host_service.rs");
    assert!(
        host.find("model_check::with_route_default(").unwrap()
            < host.find("launch_preflight::check(").unwrap()
    );
}

// ---- What a call names itself is never replaced ----

fn r6_runs(rig: &Rig, seat: &str) -> Vec<(String, String)> {
    rig.with_project_store(|store| {
        store
            .list(wefton_feature_ports::launch_judge::RUN_RECORDS, &|row| {
                row.fields.get("agentId") == Some(&s(seat))
            })
            .unwrap()
            .iter()
            .map(|row| {
                let text = |key: &str| match row.fields.get(key) {
                    Some(JsonValue::String(value)) => value.clone(),
                    other => format!("{other:?}"),
                };
                (text("model"), text("effort"))
            })
            .collect()
    })
}

fn r6_model_notices(rig: &Rig, seat: &str) -> usize {
    rig.with_project_store(|store| {
        let (notices, _) = leader_inbox::peek(store, PROJECT);
        notices
            .iter()
            .filter(|notice| {
                notice.agent == seat
                    && matches!(
                        notice.kind.as_str(),
                        "model_fallback" | "model_refusal" | "model_restored"
                    )
            })
            .count()
    })
}

fn r6_seat(rig: &Rig, seat: &str) -> (String, String, bool, bool) {
    let record = rig.agent_record(seat);
    let text = |key: &str| match record.fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => format!("{other:?}"),
    };
    (
        text("modelId"),
        text("effort"),
        record.fields.contains_key(MODEL_RETIREMENT_HOLD),
        record.fields.contains_key("retiredModelId"),
    )
}

fn r7_task(rig: &Rig, tag: &str, seat: &str) -> String {
    use wefton_feature_ports::messages::MessageService as _;

    let mut services = compose(&rig.root);
    let record = services
        .handles()
        .create_task(
            PROJECT,
            &rig.lead_actor(),
            &format!("Reply to the request for {tag}."),
            &["A reply is recorded".into()],
            &[],
            Some(seat),
        )
        .unwrap();
    close(&mut services);
    let JsonValue::Object(fields) = record else {
        panic!("task record is missing")
    };
    let JsonValue::String(task) = &fields["id"] else {
        panic!("task id is missing")
    };
    task.clone()
}

fn r6_queued_for(rig: &Rig, task: &str, seat: &str) -> Vec<String> {
    rig.with_project_store(|store| {
        store
            .list("messages", &|row| {
                row.fields.get("task_id") == Some(&s(task))
                    && row.fields.get("to") == Some(&s(seat))
                    && row.fields.get("delivery_state") == Some(&s("QUEUED"))
            })
            .unwrap()
            .iter()
            .map(|row| row.id.clone())
            .collect()
    })
}

fn r6_mismatch_words(field: &str) -> Vec<&'static str> {
    vec![
        "runtime_open_binding_mismatch",
        "thread/start",
        match field {
            "model" => "field=model",
            _ => "field=effort",
        },
    ]
}

/// A finding: `session run --model/--effort` on a seat
/// whose pin is gone with a follower ran the follower instead. Now
/// admission passes the named choice through (never the follower,
/// never a hold): where the choice is not offered it is refused as
/// itself; where it is offered the turn is attempted with exactly it.
/// Codex binds a turn to the seat's pin, so the attempt answers with
/// the binding refusal, exactly as with the pin offered.
#[test]
fn real_iso_tierflag_rvq5_session_run_honours_the_named_choice() {
    let rig = Rig::with_retirement_fixtures(true, Some(true));
    let original = catalogue(&rig);
    for (runtime, pin, follower) in RUNTIMES {
        let slug = runtime.split('.').next_back().unwrap();
        let seat = rig.spawn_seat(&format!("{slug}-r6run"), "worker", runtime, pin, "high");
        let request = enqueue(&rig, &seat, &format!("{slug}-r6run"));
        replace_catalogue(
            &rig,
            changed_catalogue(&original, Catalogue::Follower, runtime, pin, follower),
        );
        let (ok, out) = rig.cmd(&[
            "session",
            "run",
            "--agent",
            &seat,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
            "--model",
            CODEX_LIGHT,
            "--effort",
            "low",
        ]);
        if runtime == CODEX {
            assert!(!ok, "{runtime}: the named choice was replaced: {out}");
            for word in r6_mismatch_words("model") {
                assert!(out.contains(word), "{runtime}: missing {word}: {out}");
            }
            let command = out.split('`').nth(1).expect(&out);
            assert!(
                command.starts_with(&format!("wefton agent set-model {seat} ")),
                "{command}"
            );
            assert!(
                command.contains(&format!("--model {CODEX_LIGHT} --effort low")),
                "{command}"
            );
            assert!(
                !r6_runs(&rig, &seat)
                    .iter()
                    .any(|(model, _)| model == follower || model == pin),
                "{runtime}: the pin or the follower ran: {:?}",
                r6_runs(&rig, &seat)
            );
            rig.with_project_store(|store| check_queue(store, &request, true));
        } else {
            assert!(!ok, "{runtime}: an unoffered named choice ran: {out}");
            for word in ["model_unknown", CODEX_LIGHT, follower, "agent set-model"] {
                assert!(out.contains(word), "{runtime}: missing {word}: {out}");
            }
            rig.with_project_store(|store| check_queue(store, &request, true));
        }
        assert_eq!(
            r6_seat(&rig, &seat),
            (pin.to_owned(), "high".to_owned(), false, false),
            "{runtime}: the flags touched the stored seat"
        );
        assert_eq!(r6_model_notices(&rig, &seat), 0, "{runtime}");
        replace_catalogue(&rig, original.clone());
    }
    // A runtime without the native binding runs the named choice
    // literally: muse seats whose pin is gone run an offered named
    // model without switching the stored seat.
    for (index, (named, extra_row)) in [(MUSE_MODEL, None), ("muse-ember-1.0", Some(true))]
        .into_iter()
        .enumerate()
    {
        let tag = format!("r6run-muse-{index}");
        let seat = rig.spawn_seat(&tag, "worker", MUSE, MUSE_TOP, "high");
        let request = enqueue(&rig, &seat, &tag);
        let mut changed =
            changed_catalogue(&original, Catalogue::Follower, MUSE, MUSE_TOP, MUSE_MODEL);
        if extra_row.is_some()
            && let JsonValue::Array(rows) = &mut changed
        {
            rows.push(obj([
                ("model", s(named)),
                ("cli", s(MUSE)),
                ("cliId", s(named)),
                ("efforts", JsonValue::Array(vec![s("high")])),
            ]));
        }
        replace_catalogue(&rig, changed);
        let (ok, out) = rig.cmd(&[
            "session",
            "run",
            "--agent",
            &seat,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
            "--model",
            named,
            "--effort",
            "high",
        ]);
        assert!(ok, "{named}: the named choice did not run: {out}");
        assert!(
            r6_runs(&rig, &seat)
                .iter()
                .any(|(model, effort)| model == named && effort == "high"),
            "{named}: no run of the named choice: {:?}",
            r6_runs(&rig, &seat)
        );
        rig.with_project_store(|store| check_queue(store, &request, false));
        assert_eq!(
            r6_seat(&rig, &seat),
            (MUSE_TOP.to_owned(), "high".to_owned(), false, false),
            "{named}: the flags touched the stored seat"
        );
        assert_eq!(r6_model_notices(&rig, &seat), 0, "{named}");
        replace_catalogue(&rig, original.clone());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Run,
    Ask,
    Seat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Run,
    Refuse,
    Hold,
}

fn r7_rig(followers: bool) -> Rig {
    let rig = Rig::with_retirement_fixtures(true, Some(followers));
    // The fixture installs a project row directly. Give the runner's wake
    // principal ownership so it can claim a dispatch sent by the leader.
    rig.with_root_store(|store| {
        store
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert("openedBy".into(), s("human:runner"));
                row.fields.insert(
                    "policyRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(row.version + 1)),
                );
                Ok(None)
            })
            .unwrap();
    });
    rig
}

fn r7_run(rig: &Rig, seat: &str, extra: &[&str]) -> (bool, String) {
    let mut args = vec![
        "session",
        "run",
        "--agent",
        seat,
        "--project",
        PROJECT,
        "--actor",
        "human:runner",
        "--once",
    ];
    args.extend_from_slice(extra);
    rig.cmd(&args)
}

fn r7_ask(rig: &Rig, seat: &str, task: &str, extra: &[&str]) -> (bool, String) {
    let actor = rig.lead_actor();
    let mut args = vec![
        "agent",
        "ask",
        "--agent",
        seat,
        "--task",
        task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ];
    args.extend_from_slice(extra);
    rig.cmd(&args)
}

fn r7_message(rig: &Rig, id: &str) -> wefton_state_ports::store::StoredRecord {
    rig.with_project_store(|store| store.get("messages", id).unwrap().unwrap())
}

fn r7_run_id(out: &str) -> String {
    out.lines()
        .find_map(|line| {
            let receipt: serde_json::Value = serde_json::from_str(line).ok()?;
            receipt["runId"].as_str().map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("no run id in {out}"))
}

fn r7_named_request(rig: &Rig, seat: &str, tag: &str, flags: &[&str]) -> (String, String) {
    let task = r7_task(rig, tag, seat);
    let (ok, out) = r7_ask(rig, seat, &task, flags);
    assert!(ok, "{tag}: {out}");
    let queued = r6_queued_for(rig, &task, seat);
    assert_eq!(queued.len(), 1, "{tag}: {out}");
    let id = &queued[0];
    let row = r7_message(rig, id);
    let saved = wefton_state_ports::stall_zero::ModelFlags::from_record(&row);
    let expected = |flag| {
        flags
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1])
    };
    assert_eq!(saved.model.as_deref(), expected("--model"), "{tag}");
    assert_eq!(saved.effort.as_deref(), expected("--effort"), "{tag}");
    (id.clone(), r7_run_id(&out))
}

#[test]
fn real_iso_tierflag_named_ask_retries_after_catalogue_read_error() {
    let rig = r7_rig(false);
    let seat = rig.spawn_seat("catalogue-retry", "worker", CODEX, CODEX_MODEL, "high");
    let (message, run) = r7_named_request(
        &rig,
        &seat,
        "catalogue-retry",
        &["--model", CODEX_MODEL, "--effort", "high"],
    );
    let db = rusqlite::Connection::open(rig.root.join("wefton.db")).unwrap();
    db.execute(
        "INSERT INTO records(collection, id, version, body) VALUES ('runtime-model-lists', ?1, 1, '{')",
        [CODEX],
    )
    .unwrap();
    let (ok, out) = r7_run(&rig, &seat, &["--run-id", &run]);
    assert!(!ok && out.contains("model_catalog_unavailable"), "{out}");
    assert_eq!(
        r7_message(&rig, &message).fields["delivery_state"],
        s("QUEUED")
    );
    assert!(r7_refusal_notices(&rig, &message).is_empty());
    assert!(r6_runs(&rig, &seat).is_empty());
    db.execute(
        "DELETE FROM records WHERE collection='runtime-model-lists' AND id=?1 AND version=1",
        [CODEX],
    )
    .unwrap();
    assert_session_start(r7_run(&rig, &seat, &["--run-id", &run]), &seat, true);
    assert_eq!(
        r7_message(&rig, &message).fields["delivery_state"],
        s("ACKNOWLEDGED")
    );
    assert!(r7_refusal_notices(&rig, &message).is_empty());
}

#[track_caller]
fn r7_refused(out: &str, flags: &[&str], available: &str) {
    assert!(!out.contains("session_message_unavailable"), "{out}");
    assert!(out.contains("cannot run"), "{out}");
    for flag in flags.as_chunks::<2>().0 {
        assert!(out.contains(&flag.join(" ")), "{out}");
    }
    assert!(out.contains(available), "{out}");
}

#[test]
fn real_iso_tierflag_r7_a_retired_name_is_never_rewritten_after_following() {
    let rig = r7_rig(true);
    let original = catalogue(&rig);
    for (runtime, pin, follower) in RUNTIMES {
        let seat = rig.spawn_seat(&format!("a-{runtime}"), "worker", runtime, pin, "high");
        r7_named_request(&rig, &seat, &format!("a-{runtime}-switch"), &[]);
        replace_catalogue(
            &rig,
            changed_catalogue(&original, Catalogue::Follower, runtime, pin, follower),
        );
        assert_session_start(r7_run(&rig, &seat, &[]), &seat, true);
        let before = r6_seat(&rig, &seat);
        assert_eq!(before.0, follower);
        let (queued, _) = r7_named_request(&rig, &seat, &format!("a-{runtime}-named"), &[]);
        let runs = r6_runs(&rig, &seat);
        let flags = ["--model", pin, "--effort", "low"];
        let (ok, out) = r7_run(&rig, &seat, &flags);
        assert!(!ok, "{out}");
        r7_refused(&out, &flags, follower);
        assert_eq!(r6_runs(&rig, &seat), runs, "{out}");
        assert_eq!(
            r7_message(&rig, &queued).fields["delivery_state"],
            s("QUEUED")
        );

        replace_catalogue(&rig, original.clone());
        let (ok, out) = r7_run(&rig, &seat, &["--model", pin, "--effort", "high"]);
        if runtime == CODEX {
            assert!(!ok, "{out}");
            assert!(out.contains("runtime_open_binding_mismatch"), "{out}");
            r7_refused(&out, &["--model", pin, "--effort", "high"], follower);
        } else {
            assert!(ok, "{out}");
        }
        assert!(
            r6_runs(&rig, &seat).contains(&(pin.into(), "high".into())),
            "{out}"
        );
        assert_eq!(r6_seat(&rig, &seat), before);
        assert_eq!(r6_model_notices(&rig, &seat), 1);
    }
}

fn r7_refusal_notices(rig: &Rig, message: &str) -> Vec<String> {
    let sender = r7_message(rig, message).fields["from"].clone();
    rig.with_project_store(|store| {
        store
            .list("messages", &|row| {
                row.fields.get("to") == Some(&sender)
                    && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                    if body.get("kind") == Some(&s("model_refusal"))
                    && body.get("inReplyTo") == Some(&s(message)))
            })
            .unwrap()
            .into_iter()
            .map(|row| {
                let JsonValue::Object(body) = &row.fields["body"] else {
                    unreachable!()
                };
                let JsonValue::String(text) = &body["text"] else {
                    panic!("no refusal text")
                };
                text.clone()
            })
            .collect()
    })
}

#[test]
fn real_iso_tierflag_r7_b_d_named_ask_settles_once_and_gets_its_own_turn() {
    for case in [Catalogue::Follower, Catalogue::Gone] {
        let rig = r7_rig(case.signed());
        let original = catalogue(&rig);
        for (runtime, pin, follower) in RUNTIMES {
            let tag = format!("bd-{case:?}-{runtime}");
            let seat = rig.spawn_seat(&tag, "worker", runtime, pin, "high");
            let flags = ["--model", pin, "--effort", "high"];
            let (named, run) = r7_named_request(&rig, &seat, &tag, &flags);
            // Use the same task to exercise the leader's words carried by
            // subsequent requests. A named ask cannot ride in another prompt.
            let row = r7_message(&rig, &named);
            let JsonValue::String(task) = &row.fields["task_id"] else {
                panic!("no task");
            };
            let (ok, out) = r7_ask(&rig, &seat, task, &[]);
            assert!(ok, "{out}");
            let other = r6_queued_for(&rig, task, &seat)
                .into_iter()
                .find(|id| id != &named)
                .unwrap();
            assert!(
                !r7_message(&rig, &other)
                    .fields
                    .values()
                    .any(|v| matches!(v, JsonValue::Array(ids) if ids.contains(&s(&named))))
            );
            replace_catalogue(
                &rig,
                changed_catalogue(&original, case, runtime, pin, follower),
            );
            let before = r6_seat(&rig, &seat);

            if case == Catalogue::Gone {
                run_runner(&rig);
            } else {
                let (ok, out) = r7_run(&rig, &seat, &["--run-id", &run]);
                assert!(!ok, "{tag}: {out}");
                r7_refused(&out, &flags, follower);
            }
            let status = r7_message(&rig, &named);
            assert_eq!(
                status.fields["delivery_state"],
                s("FAILED"),
                "{tag}: runner status {:?}",
                rig.with_project_store(|store| {
                    let waiting = store
                        .get("runner-waiting", &format!("{PROJECT}:{seat}"))
                        .unwrap();
                    let dispatch = match status.fields.get("dispatch_id") {
                        Some(JsonValue::String(id)) => {
                            wefton_state_ports::stall_zero::DispatchLedger::new(store, PROJECT)
                                .read_liveness_snapshot(id)
                                .unwrap()
                        }
                        _ => None,
                    };
                    (waiting.map(|row| row.fields), dispatch)
                })
            );
            assert_eq!(
                r7_message(&rig, &other).fields["delivery_state"],
                s("QUEUED")
            );
            assert!(r6_runs(&rig, &seat).is_empty());
            assert_eq!(r6_seat(&rig, &seat), before);
            assert_ne!(
                rig.agent_record(&seat).fields.get("paused"),
                Some(&JsonValue::Bool(true))
            );
            let notices = r7_refusal_notices(&rig, &named);
            assert_eq!(notices.len(), 1);
            r7_refused(&notices[0], &flags, follower);

            assert_session_start(r7_run(&rig, &seat, &[]), &seat, case.switches());
            assert_eq!(
                r7_message(&rig, &named).fields["delivery_state"],
                s("FAILED")
            );
            assert_eq!(r7_refusal_notices(&rig, &named), notices);
            assert_eq!(r6_model_notices(&rig, &seat), 1);
            replace_catalogue(&rig, original.clone());
        }
    }
}

#[test]
fn real_iso_tierflag_r7_c_e_f_recorded_hold_applies_only_to_unnamed_turns() {
    let rig = r7_rig(false);
    let original = catalogue(&rig);
    for (runtime, pin, alternate) in RUNTIMES {
        let tag = format!("cef-{runtime}");
        let seat = rig.spawn_seat(&tag, "worker", runtime, pin, "high");
        let (request, run) = r7_named_request(&rig, &seat, &tag, &[]);
        let empty = rig.spawn_seat(&format!("{tag}-empty"), "worker", runtime, pin, "high");
        replace_catalogue(
            &rig,
            changed_catalogue(&original, Catalogue::Gone, runtime, pin, alternate),
        );
        let (ok, out) = r7_run(&rig, &seat, &[]);
        assert!(!ok && out.contains("model_retirement_hold"), "{out}");
        let held = r6_seat(&rig, &seat);
        assert!(held.2);
        let task = r7_task(&rig, &format!("unknown-{tag}"), &seat);
        let (ok, out) = r7_run(&rig, &empty, &["--model", "no-such-model"]);
        assert!(!ok, "{out}");
        r7_refused(&out, &["--model", "no-such-model"], alternate);
        for flags in [&["--model", "no-such-model"][..], &["--effort", "low"][..]] {
            let (ok, out) = r7_ask(&rig, &seat, &task, flags);
            assert!(!ok, "{out}");
            r7_refused(&out, flags, alternate);
            let (ok, out) = r7_run(&rig, &seat, flags);
            assert!(!ok, "{out}");
            r7_refused(&out, flags, alternate);
            if flags[0] == "--effort" {
                assert!(out.contains(pin) && out.contains("effort"), "{out}");
            }
        }
        assert!(r6_queued_for(&rig, &task, &seat).is_empty());
        let (ok, out) = r7_run(&rig, &seat, &["--run-id", &run, "--model", alternate]);
        if runtime == CODEX {
            assert!(!ok, "{out}");
            assert!(out.contains("runtime_open_binding_mismatch"), "{out}");
            r7_refused(&out, &["--model", alternate], pin);
        } else {
            assert!(ok, "{out}");
        }
        assert!(
            r6_runs(&rig, &seat).contains(&(alternate.into(), "high".into())),
            "{out}"
        );
        assert_eq!(r6_seat(&rig, &seat), held);
        assert_eq!(r6_model_notices(&rig, &seat), 1);
        check_request_state(
            &rig,
            &request,
            if runtime == CODEX {
                "QUEUED"
            } else {
                "ACKNOWLEDGED"
            },
        );

        let (ask, _) = r7_named_request(
            &rig,
            &seat,
            &format!("named-{tag}"),
            &["--model", alternate, "--effort", "high"],
        );
        let (ok, out) = r7_run(&rig, &seat, &[]);
        assert_eq!(ok, runtime != CODEX, "{out}");
        check_request_state(&rig, &ask, if ok { "ACKNOWLEDGED" } else { "FAILED" });
        assert_eq!(r6_seat(&rig, &seat), held);

        // Execute the printed repair on the same seat.
        let (_, refusal) = r7_run(&rig, &seat, &[]);
        let command = refusal
            .split("Run `wefton ")
            .nth(1)
            .expect(&refusal)
            .split('`')
            .next()
            .unwrap();
        rig.ok(&command.split_whitespace().collect::<Vec<_>>());
        assert!(!r6_seat(&rig, &seat).2);
        replace_catalogue(&rig, original.clone());
    }
}

#[track_caller]
fn check_request_state(rig: &Rig, id: &str, state: &str) {
    assert_eq!(
        r7_message(rig, id).fields["delivery_state"],
        s(state),
        "{id}"
    );
}

fn r7_model_choice_matrix((runtime, pin, follower): (&str, &str, &str)) {
    use Outcome::{Hold, Refuse, Run};
    use Source::{Ask, Run as SessionRun, Seat};
    for case in [Catalogue::Offered, Catalogue::Follower, Catalogue::Gone] {
        let rig = r7_rig(case.signed());
        let original = catalogue(&rig);
        let changed = changed_catalogue(&original, case, runtime, pin, follower);
        for (source, expected) in match case {
            Catalogue::Offered => [(SessionRun, Run), (Ask, Run), (Seat, Run)],
            Catalogue::Follower => [(SessionRun, Refuse), (Ask, Refuse), (Seat, Run)],
            Catalogue::Gone => [(SessionRun, Refuse), (Ask, Refuse), (Seat, Hold)],
            _ => unreachable!(),
        } {
            for recorded in [false, true] {
                let tag = format!("matrix-{runtime}-{case:?}-{source:?}-{recorded}");
                let seat = rig.spawn_seat(&tag, "worker", runtime, pin, "high");
                let seed = if recorded || source != Ask {
                    Some(r7_named_request(&rig, &seat, &format!("{tag}-seed"), &[]))
                } else {
                    None
                };
                if recorded {
                    let withdrawn = if case.signed() {
                        Catalogue::FollowerGone
                    } else {
                        Catalogue::Gone
                    };
                    replace_catalogue(
                        &rig,
                        changed_catalogue(&original, withdrawn, runtime, pin, follower),
                    );
                    assert_session_start(r7_run(&rig, &seat, &[]), &seat, false);
                    replace_catalogue(&rig, original.clone());
                }
                let before = r6_seat(&rig, &seat);
                assert_eq!(before.2, recorded, "{tag}");
                let flags = ["--model", pin, "--effort", "high"];
                let (message, run) = if source == Ask {
                    r7_named_request(&rig, &seat, &tag, &flags)
                } else {
                    seed.unwrap()
                };
                replace_catalogue(&rig, changed.clone());
                let args = match source {
                    SessionRun => &["--run-id", &run, flags[0], flags[1], flags[2], flags[3]][..],
                    Ask | Seat => &["--run-id", &run],
                };
                let (ok, out) = r7_run(&rig, &seat, args);
                match expected {
                    Run => {
                        assert!(ok, "{tag}: {out}");
                        let model = if source == Seat && case.switches() {
                            follower
                        } else {
                            pin
                        };
                        assert!(
                            r6_runs(&rig, &seat).contains(&(model.into(), "high".into())),
                            "{tag}: {out}"
                        );
                        check_request_state(&rig, &message, "ACKNOWLEDGED");
                    }
                    Refuse => {
                        assert!(!ok, "{tag}: {out}");
                        r7_refused(&out, &flags, follower);
                        assert!(r6_runs(&rig, &seat).is_empty(), "{tag}");
                        check_request_state(
                            &rig,
                            &message,
                            if source == Ask { "FAILED" } else { "QUEUED" },
                        );
                    }
                    Hold => {
                        assert!(!ok && out.contains("model_retirement_hold"), "{tag}: {out}");
                        assert!(r6_seat(&rig, &seat).2, "{tag}");
                        assert!(r6_runs(&rig, &seat).is_empty(), "{tag}");
                        check_request_state(&rig, &message, "QUEUED");
                    }
                }
                if source != Seat {
                    assert_eq!(r6_seat(&rig, &seat), before, "{tag}");
                }
                replace_catalogue(&rig, original.clone());
            }
        }
    }
}

#[test]
fn real_iso_tierflag_r7_model_choice_matrix_codex() {
    r7_model_choice_matrix(RUNTIMES[0]);
}

#[test]
fn real_iso_tierflag_r7_model_choice_matrix_muse() {
    r7_model_choice_matrix(RUNTIMES[1]);
}

#[test]
fn real_iso_tierflag_r7_model_choice_matrix_copilot() {
    r7_model_choice_matrix(RUNTIMES[2]);
}
