//! Commands are projections of live batch rows. They never authorize a
//! transition: the normal owner, version, snapshot and receipt checks do.
use super::*;
use wefton_foundation::next_command::PrintedCommand;

fn key() -> String {
    wefton_foundation::core_ids::new_id("broker")
        .map(|id| wefton_foundation::core_ids::opaque_id_text(&id).to_owned())
        .expect("broker is a valid id kind")
}

fn pipe(project: &str, actor: Option<&str>, request: serde_json::Value) -> String {
    let left = if cfg!(windows) {
        PrintedCommand::new("Write-Output", &[])
    } else {
        PrintedCommand::new("printf", &["%s"])
    }
    .arg(request.to_string());
    let right = PrintedCommand::wefton(&["review", "integrate"])
        .arg("--json")
        .flag("project", project)
        .opt_flag("actor", actor);
    PrintedCommand::pipeline(&[&left, &right])
}

pub(crate) fn plan(project: &str, actor: Option<&str>, main: &str) -> String {
    pipe(
        project,
        actor,
        serde_json::json!({"v":1,"op":"plan","expectMain":main,"key":key()}),
    )
}

pub(super) fn run(project: &str, actor: Option<&str>, batch: &str, version: u64) -> String {
    pipe(
        project,
        actor,
        serde_json::json!({"v":1,"op":"run","batch":batch,"version":version,"key":key()}),
    )
}

pub(crate) fn step(
    project: &str,
    actor: Option<&str>,
    batch: &StoredRecord,
) -> Option<(&'static str, String)> {
    step_at(
        project,
        actor,
        batch,
        text_field(batch, "state")?,
        batch.version,
    )
}

pub(super) fn step_at(
    project: &str,
    actor: Option<&str>,
    batch: &StoredRecord,
    state: &str,
    version: u64,
) -> Option<(&'static str, String)> {
    let id = &batch.id;
    match state {
        "planned" | "stacked" | "gating" => Some(("run", run(project, actor, id, version))),
        "held" if text_field(batch, "culpritTask").is_some() => {
            let command = PrintedCommand::wefton(&["task", "return"])
                .arg(text_field(batch, "culpritTask")?)
                .flag("reason", format!("integration:{id}"))
                .flag("project", project)
                .opt_flag("actor", actor);
            Some(("return", command.to_string()))
        }
        "ready" => {
            let command = PrintedCommand::wefton(&["review", "promote"])
                .flag("batch", id)
                .flag("version", version.to_string())
                .flag("expect-main", text_field(batch, "base")?)
                .flag("expect-tip", text_field(batch, "stackedTip")?)
                .flag("project", project)
                .opt_flag("actor", actor);
            Some(("promote", command.to_string()))
        }
        "superseded" | "promoted" => None,
        _ => Some((
            "status",
            pipe(
                project,
                actor,
                serde_json::json!({"v":1,"op":"status","batch":id}),
            ),
        )),
    }
}

pub(super) fn bound(state: &dyn StatePorts, command: String) -> Result<String, WeftonError> {
    let root = state
        .filesystem()
        .bound_data_root()
        .map_err(|_| repo_unavailable())?;
    Ok(crate::next_commands::command_at_data_dir(
        command, &root, "flag",
    ))
}

/// Once the return message and its dependency are durable, automatically
/// prepare the remaining queue. Promotion still needs an explicit owner.
pub(crate) fn remaining(
    context: &GlobalContext,
    project: &str,
    actor: &str,
    main: &str,
) -> Result<String, WeftonError> {
    let flags = Flags::parse(
        &[
            "--project".into(),
            project.into(),
            "--actor".into(),
            actor.into(),
        ],
        &["project", "actor"],
        &[],
    )?;
    let execute = |request: serde_json::Value| -> Result<serde_json::Value, WeftonError> {
        let mut out = Vec::new();
        run_json_with_stdin(
            &flags,
            context,
            Some(request.to_string().as_bytes()),
            &mut out,
            None,
        )?;
        serde_json::from_slice(&out).map_err(|_| repo_unavailable())
    };
    let plan = execute(serde_json::json!({"v":1,"op":"plan","expectMain":main,"key":key()}))?;
    let result = if plan["state"] == "planned" {
        execute(
            serde_json::json!({"v":1,"op":"run","batch":plan["batch"],"version":plan["version"],"key":key()}),
        )?
    } else {
        plan
    };
    result["command"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(repo_unavailable)
}
