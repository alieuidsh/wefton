use std::process::Command;
use std::time::Duration;
use wefton_process::bounded::{
    BoundedOutcome, BoundedSpec, BoundedStdin, command_args, command_env, run_bounded,
};

pub(super) fn run(command: Command, timeout: Duration) -> BoundedOutcome {
    let mut env = command_env(&command);
    if let Ok(root) = std::env::var("SystemRoot") {
        env.insert("SystemRoot".into(), root);
    }
    run_bounded(BoundedSpec {
        program: command.get_program().to_string_lossy().into_owned(),
        args: command_args(&command),
        env,
        cwd: Default::default(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(1),
        max_output: 16 * 1024,
        stdout_cap: 16 * 1024,
        stderr_cap: 16 * 1024,
        appcontainer_sid: None,
    })
}
