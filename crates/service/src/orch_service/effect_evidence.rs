use wefton_feature_ports::intake::{EffectEvidence, EffectScope};

pub(super) fn mismatch(
    issued: &EffectEvidence,
    supplied: &EffectEvidence,
    principal: &str,
    operation: &str,
    scope: &EffectScope,
) -> Option<&'static str> {
    if issued != supplied {
        Some("evidence_mismatch")
    } else if issued.principal != principal {
        Some("principal_mismatch")
    } else if issued.operation != operation {
        Some("operation_mismatch")
    } else if &issued.scope != scope {
        Some("scope_mismatch")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn evidence() -> EffectEvidence {
        EffectEvidence {
            decision_id: "issued".into(),
            principal: "agent:a".into(),
            operation: "session.run".into(),
            authorization_revision: 7,
            scope: EffectScope {
                project_id: Some("p".into()),
                task_id: None,
                workspace_root: None,
                workspace_identity: None,
                resource: Some("a".into()),
                runtime_id: Some("r".into()),
                plugin_id: None,
                run_id: None,
            },
        }
    }
    #[test]
    fn integrity_precedes_independent_actual_tuple() {
        let issued = evidence();
        let mut altered = issued.clone();
        altered.authorization_revision = 8;
        assert_eq!(
            mismatch(&issued, &altered, "agent:b", "session.stop", &issued.scope),
            Some("evidence_mismatch")
        );
        assert_eq!(
            mismatch(&issued, &issued, "agent:b", "session.stop", &issued.scope),
            Some("principal_mismatch")
        );
        assert_eq!(
            mismatch(&issued, &issued, "agent:a", "session.stop", &issued.scope),
            Some("operation_mismatch")
        );
        let mut scope = issued.scope.clone();
        scope.runtime_id = Some("other".into());
        assert_eq!(
            mismatch(&issued, &issued, "agent:a", "session.run", &scope),
            Some("scope_mismatch")
        );
        assert_eq!(
            mismatch(&issued, &issued, "agent:a", "session.run", &issued.scope),
            None
        );
    }
}
