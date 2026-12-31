//! ACCEPTANCE:
use std::{path::Path, sync::Arc};
use wefton_cli::{
    cli_batch::{batch_exit, batch_result_json, execute_batch},
    cli_output::ExitCode,
    command_registry::{RegisteredCommands, command_registry, register_group},
};
use wefton_feature_ports::commands::*;
use wefton_foundation::core_error::{JsonValue, WeftonError};

fn registry(path: &Path) -> RegisteredCommands {
    let registry = command_registry(
        GlobalContext {
            data_dir: path.into(),
            data_source: "test".into(),
            actor: Some("agent:worker".into()),
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        },
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    register_group(
        &registry,
        CommandSpec {
            group: "example".into(),
            subcommands: vec![],
            usage: vec![],
        },
        operation,
    )
    .unwrap();
    registry
}
fn operation(args: &[String], ctx: &GlobalContext) -> Result<ExitCode, WeftonError> {
    assert_eq!(ctx.actor.as_deref(), Some("agent:worker"));
    match args[1].as_str() {
        "interrupt" => std::fs::write(
            ctx.data_dir
                .join(wefton_foundation::RESTORE_INCOMPLETE_FILE),
            b"",
        )
        .unwrap(),
        "bad" => return Ok(ExitCode::UsageError),
        "nested" => {
            return batch_exit(&execute_batch(
                &request(&["good"]),
                &registry(&ctx.data_dir),
            )?);
        }
        _ => {}
    }
    Ok(ExitCode::Success)
}
fn request(names: &[&str]) -> BatchRequest {
    BatchRequest {
        ops: names
            .iter()
            .enumerate()
            .map(|(i, name)| BatchOperation {
                line: i + 1,
                cmd: vec!["example".into(), name.to_string()],
                expect: BatchExpectation { exit: 0 },
            })
            .collect(),
        best_effort: false,
        sha256: String::new(),
    }
}

#[test]
fn extension_batch_stop_and_best_effort() {
    let live = registry(Path::new(""));
    let mut batch = request(&["good", "bad", "good"]);
    for best in [false, true] {
        batch.best_effort = best;
        let rows = live.batch_result(&batch).unwrap();
        assert_eq!(batch_exit(&rows).unwrap(), ExitCode::RuntimeFailure);
        let json: serde_json::Value = serde_json::from_str(
            &batch_result_json(&rows, &wefton_foundation::redact::held_value_registry()).unwrap(),
        )
        .unwrap();
        assert_eq!(json[1]["exit"], 2);
        assert_eq!(json[2]["skipped"], !best);
    }
    batch.best_effort = false;
    batch.ops[1].expect.exit = 2;
    let rows = live.batch_result(&batch).unwrap();
    assert_eq!(batch_exit(&rows).unwrap(), ExitCode::Success);
    assert_eq!(rows[2].exit, Some(0));
}

#[test]
fn batch_op_hits_single_command_preflight() {
    let root = std::env::temp_dir().join(format!("wefton-batch-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let result = registry(&root).batch_result(&request(&["interrupt", "good"]));
    std::fs::remove_dir_all(&root).unwrap();
    let rows = result.unwrap();
    assert_eq!(
        rows[1].reason.as_deref(),
        Some("data_dir_restore_incomplete")
    );
    assert_eq!(rows[1].exit, Some(1));
}

#[test]
fn batch_cannot_raise_actor() {
    let live = registry(Path::new("data"));
    for flags in [
        vec!["--actor", "human:admin"],
        vec!["--actor=human:admin"],
        vec!["--data-dir=other", "--data-dir", "data"],
    ] {
        let mut batch = request(&["good"]);
        batch.ops[0].cmd.extend(flags.into_iter().map(String::from));
        let error = live.batch_result(&batch).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("batch_op_context_mismatch".into())
        );
    }
    let rows = live.batch_result(&request(&["nested"])).unwrap();
    assert_eq!(rows[0].reason.as_deref(), Some("batch_nested"));
}
