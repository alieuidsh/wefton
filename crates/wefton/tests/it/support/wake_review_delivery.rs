//! Build the delivery that a review assignment commits before the runner wakes.
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

pub(super) fn queued(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
    copy: Option<JsonValue>,
) {
    let text = |s: &str| JsonValue::String(s.into());
    let task = "task-1";
    let run = "run_00000000000000000000000000000011";
    let revision = JsonValue::Number(JsonNumber::Unsigned(1));
    store
        .update("messages", request, None, &mut |row| {
            row.fields.insert("project_id".into(), text(project));
            row.fields.insert("task_id".into(), text(task));
            let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                panic!()
            };
            body.insert("taskId".into(), text(task));
            body.insert("reportRevision".into(), revision.clone());
            Ok(None)
        })
        .unwrap();
    let mut fields = std::collections::BTreeMap::from([
        ("projectId".into(), text(project)),
        ("state".into(), text("REPORTED")),
        ("reviewerAgentId".into(), text(reviewer)),
        ("reviewRequestMessageId".into(), text(request)),
        ("reportRevision".into(), revision.clone()),
    ]);
    if let Some(copy) = copy {
        fields.insert("reviewCopy".into(), copy);
    }
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields,
            },
        )
        .unwrap();
    store
        .insert(
            "review-outbox",
            &InsertRecord {
                id: request.into(),
                fields: [
                    ("task".into(), text(task)),
                    ("revision".into(), revision),
                    ("part".into(), text("_single")),
                    ("reviewer".into(), text(reviewer)),
                    ("request".into(), text(request)),
                    ("runId".into(), text(run)),
                    ("projectId".into(), text(project)),
                    ("actor".into(), text("human:test")),
                    ("state".into(), text("ready")),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "runs",
            &InsertRecord {
                id: run.into(),
                fields: [
                    ("taskId".into(), text(task)),
                    ("agentId".into(), text(reviewer)),
                    ("requestMessageId".into(), text(request)),
                    ("requestId".into(), text(&format!("review:{request}"))),
                    ("runId".into(), text(run)),
                    ("projectId".into(), text(project)),
                    ("status".into(), text("queued")),
                ]
                .into(),
            },
        )
        .unwrap();
}
