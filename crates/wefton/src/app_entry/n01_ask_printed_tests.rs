use super::{Fixture, ask_args, choice_inputs, parsed, worker_assignment};

#[test]
fn an_ask_by_name_prints_the_agent_id() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let choice = choice_inputs(worker_assignment("model-one", "high"));
    let (_, lines) = f
        .run_choice(&ask_args("worker", &task, &lead, &[]), &choice)
        .expect("ask by agent name");
    assert_eq!(parsed(&lines[0])["agentId"], agent.as_str());
}

#[cfg(not(feature = "stall-zero-a"))]
#[test]
fn a_resource_requirement_is_refused_where_it_cannot_be_honoured() {
    let f = Fixture::new();
    let (_, task, lead) = f.spawn_with_first_ask();
    let runs = f.rows("runs").len();
    let error = f
        .run(&ask_args(
            "worker",
            &task,
            &lead,
            &["--require-resource", "windows-build"],
        ))
        .expect_err("the flag has no effect in this build");
    assert!(
        error.message.contains("--require-resource"),
        "{}",
        error.message
    );
    assert_eq!(f.rows("runs").len(), runs, "nothing was queued");
}
