use super::*;

/// What a turn's records stand for, as short words: `+id` started, `-id`
/// ended, `bg:id` went into the background, `out:id` printed.
fn read(lines: &str) -> Vec<String> {
    let mut tools = MuseTools::default();
    let mut words = Vec::new();
    for line in lines.lines().filter(|line| line.starts_with('{')) {
        let record = crate::meta_muse::to_json(serde_json::from_str(line).expect(line));
        for event in tools.observe(&record) {
            match event {
                TurnEventKind::ToolStart { activity_id } => words.push(format!("+{activity_id}")),
                TurnEventKind::ToolEnd { activity_id } => words.push(format!("-{activity_id}")),
                TurnEventKind::Progress { detail } => {
                    let fields = object(&detail).expect("detail");
                    let id = text(fields, "activity_id").expect("id");
                    match text(fields, "kind") {
                        Some("tool_background") => words.push(format!("bg:{id}")),
                        Some("tool_output") => words.push(format!("out:{id}")),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    words
}

fn task(step: &str, id: &str, event: &str) -> String {
    format!(
        r#"{{"payload_type":"task.lifecycle.{step}","payload":{{"task_id":"{id}","run_stream":{{"id":"run","kind":"run"}},"event":{{"task_id":"{id}"{event}}}}}}}"#
    )
}

fn begun(id: &str, kind: &str) -> String {
    [
        task("proposed", id, &format!(r#","task_kind":"{kind}""#)),
        task(
            "scheduled",
            id,
            &format!(r#","idempotency_key":"tool:call_{id}""#),
        ),
        task("started", id, ""),
    ]
    .join("\n")
}

fn result(id: &str, outcome: &str) -> String {
    format!(
        r#"{{"payload_type":"tool.result","payload":{{"call_id":"call_{id}","correlation_facts":{{"outcome":"{outcome}"}}}}}}"#
    )
}

#[test]
fn every_way_a_tool_is_over_is_read() {
    for form in ENDED {
        let lines = [begun("a", "tool.bash"), task(form, "a", "")].join("\n");
        assert_eq!(read(&lines), ["+a", "-a"], "{form}");
    }
}

#[test]
fn a_command_that_goes_into_the_background_is_told_apart() {
    let lines = [begun("a", "tool.bash"), result("a", "success")].join("\n");
    assert_eq!(read(&lines), ["+a", "bg:a"]);
    let later = [lines, task("completed", "a", "")].join("\n");
    assert_eq!(read(&later), ["+a", "bg:a", "-a"]);
}

#[test]
fn a_refused_call_whose_task_never_closes_is_over() {
    let lines = [begun("a", "tool.bash"), result("a", "failure")].join("\n");
    assert_eq!(read(&lines), ["+a", "-a"]);
}

#[test]
fn a_new_model_step_ends_a_tool_whose_end_was_lost() {
    let lines = [
        begun("a", "tool.bash"),
        begun("note", "reminder.agent.todo-reminder"),
        begun("m", "model.meta.response"),
    ]
    .join("\n");
    assert_eq!(read(&lines), ["+a", "+note", "-a", "+m"]);
}

#[test]
fn output_is_a_sign_of_its_own_tool() {
    let lines = [begun("a", "tool.bash"), task("output", "a", "")].join("\n");
    assert_eq!(read(&lines), ["+a", "out:a"]);
}

/// The sequence of a recorded turn, without the agent's text: a command yields
/// into the background after five minutes, the agent goes on, and no closing
/// record of that command arrives.
#[test]
fn the_recorded_background_command_does_not_stay_a_running_tool() {
    let words = read(include_str!(
        "../../tests/it/fixtures/rt24/muse_background_command.jsonl"
    ));
    assert_eq!(
        words,
        [
            "+m1", "-m1", "+bg", "out:bg", "bg:bg", "+m2", "-m2", "+next", "out:next", "-next",
            "+m3", "-m3"
        ]
    );
}
