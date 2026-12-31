use super::*;
use wefton_state_ports::store::{AuditObligation, AuditedChange, StoredRecord};

pub(super) fn commit_close(
    tasks: &TaskLifecycle,
    record: StoredRecord,
    actor: &str,
    task: &TaskRecord,
    mut data: BTreeMap<String, JsonValue>,
    extra_changes: &[wefton_state_ports::store::AuditedChange],
    mut audit: Vec<AuditObligation>,
) -> Result<(), WeftonError> {
    let event_id = format!("task.close:{}:{}", record.id, record.version);
    let key = format!(
        "audit.obligation/{}",
        event_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    data.insert("outboxKey".into(), JsonValue::String(key.clone()));
    let scope = JsonValue::Object(
        [
            (
                "projectId".into(),
                JsonValue::String(task.project_id.clone()),
            ),
            ("taskId".into(), JsonValue::String(task.id.clone())),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "task.close",
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(data.clone()),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let store = tasks._state.store();
    let mut changes = Vec::new();
    let complete = !matches!(task.state, TaskState::Reported);
    if complete && tasks.stall_results {
        use wefton_contracts::stall_zero::ResultDisposition;
        use wefton_state_ports::stall_zero_results::{ResultSettlement, stage_disposition};
        let report = record.fields.get("stallReportResult");
        let verdict = match data.get("reviewId") {
            Some(JsonValue::String(id)) => Some(format!("verdict:{id}")),
            _ => None,
        };
        for id in report
            .and_then(|field| match field {
                JsonValue::String(id) => Some(id.as_str()),
                _ => None,
            })
            .into_iter()
            .chain(verdict.as_deref())
        {
            changes.extend(stage_disposition(
                store,
                ResultSettlement {
                    project: &task.project_id,
                    task: &task.id,
                    revision: task.report_revision,
                    id,
                    actor,
                    at: tasks._clock.now(),
                    disposition: ResultDisposition::Closed,
                },
            )?);
        }
    }
    changes.push(AuditedChange::Replace {
        collection: TASKS.into(),
        record,
    });
    let wefton_state_ports::store::Bounded::Complete(notices) = store.list_bounded("messages", &|row| {
        let is_text = |key: &str, expected: &str| {
            matches!(row.fields.get(key), Some(JsonValue::String(value)) if value == expected)
        };
        let review_notice = matches!(row.fields.get("body"), Some(JsonValue::Object(body))
            if matches!(body.get("kind"), Some(JsonValue::String(kind))
                if matches!(kind.as_str(), "review_request" | "rework_request" | "rework_limit")));
        is_text("task_id", &task.id)
            && ((complete && is_text("type", "INFO")) || review_notice)
            && ["QUEUED", "ROUTED", "INJECTED"].iter().any(|state| is_text("delivery_state", state))
    },4096,4_096_000)? else { return Err(invalid("close notice scan limit")); };
    changes.extend(notices.into_iter().map(|mut record| {
        record.fields.insert(
            "delivery_state".into(),
            JsonValue::String("ACKNOWLEDGED".into()),
        );
        record.fields.insert(
            "outcome".into(),
            JsonValue::String("obsolete_notice".into()),
        );
        AuditedChange::Replace {
            collection: "messages".into(),
            record,
        }
    }));
    // Caller-prepared changes (the completion ledger anchor) commit in the
    // same audited transaction as the close.
    if complete {
        changes.extend(extra_changes.iter().cloned());
        audit.push(AuditObligation {
            key,
            after_seq: 0,
            event,
        });
    }
    store.commit_audited_at_head(&changes, &audit)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_report(
    tasks: &TaskLifecycle,
    mut record: StoredRecord,
    patch: BTreeMap<String, JsonValue>,
    task: &TaskRecord,
    actor: &str,
    partial: bool,
    previous: &[AuditObligation],
    written_label: Option<&str>,
) -> Result<TaskRecord, WeftonError> {
    use wefton_contracts::stall_zero::ResultKind;
    use wefton_state_ports::stall_zero_results::{pending_result, stage_report};

    let id = if partial {
        format!("partial:{}:{}", task.id, record.version)
    } else {
        format!("report:{}:{}", task.id, task.report_revision + 1)
    };
    if patch.contains_key("state") {
        wefton_contracts::review_wait::end_review_wait(&mut record.fields);
    }
    record.fields.extend(patch);
    if tasks.stall_results {
        record
            .fields
            .insert("stallReportResult".into(), JsonValue::String(id.clone()));
    }
    let result = decode_record(&record)?;
    let action = if partial {
        "task.report_partial"
    } else {
        "task.report"
    };
    let kind = if partial {
        ResultKind::PartialReport
    } else {
        ResultKind::Report
    };
    let store = tasks._state.store();
    let mut changes = if tasks.stall_results {
        let pending = pending_result(
            &task.project_id,
            &task.id,
            id.clone(),
            result.report_revision,
            kind,
            tasks._clock.now(),
        );
        stage_report(store, &pending, actor)?
    } else {
        Vec::new()
    };
    if !partial {
        changes.extend(dispatch_intent(store, &record)?);
    }
    changes.push(AuditedChange::Replace {
        collection: TASKS.into(),
        record,
    });
    let mut obligations = previous.to_vec();
    if partial {
        let audit_id = format!("{action}:{id}");
        let key = format!(
            "audit.obligation/{}",
            audit_id
                .bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        );
        let scope = JsonValue::Object(
            [
                (
                    "projectId".into(),
                    JsonValue::String(task.project_id.clone()),
                ),
                ("taskId".into(), JsonValue::String(task.id.clone())),
            ]
            .into(),
        );
        let mut data_fields =
            BTreeMap::from([("outboxKey".into(), JsonValue::String(key.clone()))]);
        if tasks.stall_results {
            data_fields.insert("resultId".into(), JsonValue::String(id));
        }
        super::flow::insert_written_label(&mut data_fields, written_label);
        let data = JsonValue::Object(data_fields);
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            action,
            &scope,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        obligations.push(AuditObligation {
            key,
            after_seq: 0,
            event,
        });
    } else {
        let (key, event) = super::report_audit_event(actor, &result, written_label)?;
        obligations.push(AuditObligation {
            key,
            after_seq: 0,
            event,
        });
    }
    store.commit_audited_at_head(&changes, &obligations)?;
    Ok(result)
}

/// The reporter can exit before automatic partitioning starts. Preserve
/// discovery in the report CAS, including the generation, author and tip.
pub(super) fn dispatch_intent(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
) -> Result<Option<AuditedChange>, WeftonError> {
    const PENDING: &str = "review-part-dispatch-pending";
    let fields = &task.fields;
    let planned = matches!(fields.get("reviewPlan"),Some(JsonValue::Object(plan)) if matches!(plan.get("review"),Some(JsonValue::String(mode)) if mode=="full" || mode=="sampled"));
    if (!planned && !wefton_feature_ports::review_freshness::repair_followup(fields))
        || !matches!(fields.get("assignee"),Some(JsonValue::String(id)) if !id.is_empty())
    {
        return Ok(None);
    }
    let mut data = BTreeMap::from([("taskId".into(), JsonValue::String(task.id.clone()))]);
    for key in [
        "projectId",
        "assignee",
        "reportRevision",
        "workerGeneration",
        "tip",
        "assignedBase",
        "generation",
    ] {
        if let Some(value) = fields.get(key) {
            data.insert(key.into(), value.clone());
        }
    }
    Ok(Some(match store.get(PENDING, &task.id)? {
        Some(mut record) => {
            record.fields = data;
            AuditedChange::Replace {
                collection: PENDING.into(),
                record,
            }
        }
        None => AuditedChange::Insert {
            collection: PENDING.into(),
            record: wefton_state_ports::store::InsertRecord {
                id: task.id.clone(),
                fields: data,
            },
        },
    }))
}

pub(super) fn commit_automatic_report(
    tasks: &TaskLifecycle,
    record: StoredRecord,
    intent: AuditedChange,
    actor: &str,
    mut stale: Vec<AuditObligation>,
    written_label: Option<&str>,
) -> Result<TaskRecord, WeftonError> {
    let result = decode_record(&record)?;
    let (key, event) = super::report_audit_event(actor, &result, written_label)?;
    stale.push(AuditObligation {
        key,
        after_seq: 0,
        event,
    });
    tasks._state.store().commit_audited_at_head(
        &[
            AuditedChange::Replace {
                collection: TASKS.into(),
                record,
            },
            intent,
        ],
        &stale,
    )?;
    Ok(result)
}
