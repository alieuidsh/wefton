//! A `session run` that fails before anything was sent ends with its own exit
//! code, which the runner does not count against the message.
#[test]
fn a_session_run_that_sent_nothing_has_its_own_exit_code_for_the_runner_only() {
    assert_eq!(exit_of_a_refused_run(true), Some(75));
    assert_eq!(exit_of_a_refused_run(false), Some(1));
}

fn exit_of_a_refused_run(from_runner: bool) -> Option<i32> {
    let data = tempfile::tempdir().expect("data folder");
    let mut command = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"));
    command.env_remove("WEFTON_TURN_END_CODE");
    if from_runner {
        command.env("WEFTON_TURN_END_CODE", "1");
    }
    let output = command
        .args(["session", "run", "--agent", "nobody", "--project", "none"])
        .args(["--actor", "human:test", "--once", "--data-dir"])
        .arg(data.path())
        .env_remove("WEFTON_ACTOR")
        .output()
        .expect("run wefton");
    output.status.code()
}
