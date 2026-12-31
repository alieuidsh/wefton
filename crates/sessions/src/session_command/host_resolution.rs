use std::collections::BTreeMap;
use wefton_feature_ports::{
    agents::AgentService, projects::ProjectService, sessions::SessionHostRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct HostIdentity {
    pub(super) project_id: String,
    pub(super) agent_id: String,
    pub(super) runtime_plugin_id: String,
}

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "session run identity cannot be resolved".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

pub(super) fn validate_write(
    write: bool,
    record: &JsonValue,
    reviewer_bound: bool,
) -> Result<(), WeftonError> {
    if !write {
        return Ok(());
    }
    let JsonValue::Object(fields) = record else {
        return Err(failure(ErrorCode::IntegrityFailure, "agent_record_invalid"));
    };
    let Some(JsonValue::String(role)) = fields.get("role") else {
        return Err(failure(ErrorCode::IntegrityFailure, "agent_record_invalid"));
    };
    if !(reviewer_bound && role.eq_ignore_ascii_case("reviewer"))
        && !["worker", "engineer"]
            .iter()
            .any(|allowed| role.eq_ignore_ascii_case(allowed))
    {
        return Err(failure(
            ErrorCode::PluginNotReady,
            "agent_role_write_unconfirmed",
        ));
    }
    Ok(())
}

pub(super) fn resolve(
    request: &SessionHostRequest,
    agents: &dyn AgentService,
    projects: &dyn ProjectService,
) -> Result<HostIdentity, WeftonError> {
    Ok(resolve_record(request, agents, projects)?.0)
}

type AgentFields = BTreeMap<String, JsonValue>;

fn resolve_record(
    request: &SessionHostRequest,
    agents: &dyn AgentService,
    projects: &dyn ProjectService,
) -> Result<(HostIdentity, AgentFields), WeftonError> {
    resolve_using(
        request,
        || projects.projects(),
        |reference, project| agents.resolve_agent_id(reference, project),
        |id| agents.get_agent(id),
    )
}

fn startable(status: Option<&str>) -> Result<(), WeftonError> {
    match status {
        Some("IDLE" | "BUSY") => Ok(()),
        Some("RETIRED") => Err(failure(ErrorCode::Conflict, "agent_retired")),
        _ => Err(failure(ErrorCode::IntegrityFailure, "agent_status_invalid")),
    }
}

pub(super) fn revalidate(
    request: &SessionHostRequest,
    agents: &dyn AgentService,
    projects: &dyn ProjectService,
    identity: &HostIdentity,
) -> Result<(SessionHostRequest, JsonValue), WeftonError> {
    let (now, fields) = resolve_record(request, agents, projects)?;
    if now != *identity {
        return Err(failure(ErrorCode::Conflict, "agent_target_changed"));
    }
    let status = match fields.get("status") {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    startable(status)?;
    let mut request = request.clone();
    use_agent_setting(&mut request.model, &fields, "modelId", "model")?;
    use_agent_setting(&mut request.effort, &fields, "effort", "effort")?;
    Ok((request, JsonValue::Object(fields)))
}

fn use_agent_setting(
    setting: &mut Option<String>,
    fields: &AgentFields,
    key: &str,
    field: &str,
) -> Result<(), WeftonError> {
    if setting.is_none() {
        match fields.get(key) {
            None | Some(JsonValue::Null) => {}
            Some(JsonValue::String(value)) if !value.is_empty() => *setting = Some(value.clone()),
            _ => {
                let mut error =
                    failure(ErrorCode::IntegrityFailure, "agent_runtime_setting_invalid");
                error
                    .details
                    .insert("field".into(), JsonValue::String(field.into()));
                return Err(error);
            }
        }
    }
    Ok(())
}

fn resolve_using(
    request: &SessionHostRequest,
    projects: impl FnOnce() -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError>,
    resolve_agent: impl FnOnce(&str, Option<&str>) -> Result<String, WeftonError>,
    get_agent: impl FnOnce(&str) -> Result<JsonValue, WeftonError>,
) -> Result<(HostIdentity, AgentFields), WeftonError> {
    let projects = projects()?;
    let selected = if let Some(reference) = request.project.as_deref() {
        let mut matching = projects
            .iter()
            .filter(|p| p.id == reference || p.name == reference);
        let first = matching
            .next()
            .ok_or_else(|| failure(ErrorCode::NotFound, "project_not_found"))?;
        if matching.next().is_some() {
            return Err(failure(ErrorCode::Conflict, "project_ambiguous"));
        }
        Some(first.id.as_str())
    } else {
        None
    };
    let agent_id = resolve_agent(&request.agent, selected)?;
    let record = get_agent(&agent_id)?;
    validate_write(request.write, &record, true)?;
    let JsonValue::Object(fields) = record else {
        return Err(failure(ErrorCode::IntegrityFailure, "agent_record_invalid"));
    };
    let string = |name: &str| match fields.get(name) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value.as_str()),
        _ => Err(failure(ErrorCode::IntegrityFailure, "agent_record_invalid")),
    };
    if string("id")? != agent_id {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "agent_identity_mismatch",
        ));
    }
    let project_id = string("projectId")?;
    if selected.is_some_and(|value| value != project_id)
        || !projects.iter().any(|p| p.id == project_id)
    {
        return Err(failure(ErrorCode::NotFound, "agent_project_mismatch"));
    }
    Ok((
        HostIdentity {
            project_id: project_id.into(),
            agent_id,
            runtime_plugin_id: string("runtimePluginId")?.into(),
        },
        fields,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::UNIX_EPOCH;
    use wefton_feature_ports::projects::ProjectRecord;

    fn request() -> SessionHostRequest {
        SessionHostRequest {
            agent: "worker".into(),
            project: Some("name".into()),
            write: false,
            actor: Some("human:x".into()),
            model: None,
            effort: None,
            poll_ms: None,
            max_hops: None,
            idle_exit_ms: None,
            instructions: None,
            no_instructions: false,
            once: true,
            fresh: false,
            context: None,
            ignore_quota: false,
            operation_budget_ms: None,
            run_id: None,
            data_dir: None,
        }
    }
    fn project() -> ProjectRecord {
        ProjectRecord {
            id: "p1".into(),
            name: "name".into(),
            repo: None,
            policy: JsonValue::Null,
            created_at: UNIX_EPOCH,
        }
    }
    fn record(project: &str) -> JsonValue {
        JsonValue::Object(
            [
                ("id".into(), JsonValue::String("a1".into())),
                ("projectId".into(), JsonValue::String(project.into())),
                (
                    "runtimePluginId".into(),
                    JsonValue::String("runtime.r".into()),
                ),
            ]
            .into_iter()
            .collect(),
        )
    }
    #[test]
    fn resolves_in_order_and_rejects_foreign_agent() {
        let calls = RefCell::new(Vec::new());
        let result = resolve_using(
            &request(),
            || {
                calls.borrow_mut().push("projects");
                Ok(vec![project()])
            },
            |reference, selected| {
                calls.borrow_mut().push("resolve");
                assert_eq!((reference, selected), ("worker", Some("p1")));
                Ok("a1".into())
            },
            |id| {
                calls.borrow_mut().push("agent");
                assert_eq!(id, "a1");
                Ok(record("p1"))
            },
        )
        .unwrap();
        assert_eq!(
            result.0,
            HostIdentity {
                project_id: "p1".into(),
                agent_id: "a1".into(),
                runtime_plugin_id: "runtime.r".into()
            }
        );
        assert_eq!(*calls.borrow(), vec!["projects", "resolve", "agent"]);
        let error = resolve_using(
            &request(),
            || Ok(vec![project()]),
            |_, _| Ok("a1".into()),
            |_| Ok(record("p2")),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("agent_project_mismatch".into()))
        );
    }
    #[test]
    fn status_comes_from_the_same_record_as_the_identity() {
        let mut changed = record("p1");
        if let JsonValue::Object(fields) = &mut changed {
            fields.insert("status".into(), JsonValue::String("IDLE".into()));
            fields.insert(
                "runtimePluginId".into(),
                JsonValue::String("runtime.other".into()),
            );
        }
        let (identity, fields) = resolve_using(
            &request(),
            || Ok(vec![project()]),
            |_, _| Ok("a1".into()),
            |_| Ok(changed),
        )
        .unwrap();
        assert_eq!(identity.runtime_plugin_id, "runtime.other");
        assert_eq!(fields["status"], JsonValue::String("IDLE".into()));
    }
    #[test]
    fn launch_checks_roster_eligibility_under_the_session_lock() {
        assert!(startable(Some("IDLE")).is_ok());
        assert!(startable(Some("BUSY")).is_ok());
        for (status, code, reason) in [
            (Some("RETIRED"), ErrorCode::Conflict, "agent_retired"),
            (None, ErrorCode::IntegrityFailure, "agent_status_invalid"),
            (
                Some(""),
                ErrorCode::IntegrityFailure,
                "agent_status_invalid",
            ),
            (
                Some("idle"),
                ErrorCode::IntegrityFailure,
                "agent_status_invalid",
            ),
            (
                Some("STARTING"),
                ErrorCode::IntegrityFailure,
                "agent_status_invalid",
            ),
        ] {
            let error = startable(status).unwrap_err();
            assert_eq!(error.code, code, "{status:?}");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into()))
            );
        }
    }
    #[test]
    fn missing_or_ambiguous_project_does_not_resolve_agent() {
        for projects in [vec![], vec![project(), project()]] {
            let error = resolve_using(
                &request(),
                || Ok(projects),
                |_, _| panic!("agent lookup"),
                |_| panic!("agent read"),
            )
            .unwrap_err();
            assert!(matches!(
                error.code,
                ErrorCode::NotFound | ErrorCode::Conflict
            ));
        }
    }
}
