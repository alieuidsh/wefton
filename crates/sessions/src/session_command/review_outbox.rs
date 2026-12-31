use super::*;

const OUTBOX: &str = "review-outbox";

/// Normal assignments commit ready. Recovery can also finish an older
/// delivery whose message is durable and retire obsolete requests.
pub(super) fn recover(
    services: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn StorePort,
    project: &str,
) -> Result<(), WeftonError> {
    let pending = store.list(OUTBOX, &|row| text(&row.fields, "state") == Some("pending"))?;
    for candidate in pending {
        let result = wefton_state_ports::store::project_command(store, project, true, || {
            let Some(row) = store.get(OUTBOX, &candidate.id)? else {
                return Ok(());
            };
            if text(&row.fields, "state") != Some("pending") {
                return Ok(());
            }
            let finish = |run: Option<String>| {
                store
                    .update(OUTBOX, &row.id, Some(row.version), &mut |r| {
                        if let Some(run) = &run {
                            r.fields
                                .insert("runId".into(), JsonValue::String(run.clone()));
                        }
                        r.fields.insert(
                            "state".into(),
                            JsonValue::String(
                                if run.is_some() { "ready" } else { "retired" }.into(),
                            ),
                        );
                        Ok(None)
                    })
                    .map(|_| ())
            };
            let f = &row.fields;
            let (
                Some(task_id),
                Some(reviewer),
                Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    revision,
                ))),
            ) = (text(f, "task"), text(f, "reviewer"), f.get("revision"))
            else {
                return finish(None);
            };
            let Some(task) = store.get("tasks", task_id)? else {
                return finish(None);
            };
            let part = text(f, "part").filter(|p| *p != "_single");
            if text(f, "request") != Some(row.id.as_str())
                || text(f, "projectId") != Some(project)
                || text(&task.fields, "projectId") != Some(project)
                || !pending_part(&task, reviewer, &row.id, *revision, part)
                || part.is_some() && f.get("oid") != task.fields.get("reviewPartsOid")
                || text(&task.fields, "tip").is_some_and(|oid| text(f, "oid") != Some(oid))
                || store.get("messages", &row.id)?.is_none()
            {
                return finish(None);
            }
            let Some(actor) = text(f, "actor") else {
                return finish(None);
            };
            finish(Some(services.queue_review_request(
                project, task_id, reviewer, &row.id, actor,
            )?))
        });
        if let Err(error) = result {
            wefton_foundation::eprintln_clean!(
                "review outbox deferred for {}: {:?}",
                candidate.id,
                error.code
            );
        }
    }
    Ok(())
}
