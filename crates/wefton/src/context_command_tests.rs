#[cfg(test)]
mod context_policy_tests {
    use super::*;
    use wefton_foundation::core_error::JsonValue;

    #[test]
    fn clear_accepts_project_selector_and_refuses_missing_data() {
        let dir = tempfile::tempdir().unwrap();
        let context = GlobalContext {
            data_dir: dir.path().join("missing"),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let args = [
            "context",
            "clear",
            "--agent",
            "worker",
            "--project",
            "project-one",
        ]
        .map(str::to_owned);
        let mut output = Vec::new();
        let error = run_clear(&args, &context, &mut output).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("data_dir_missing".into()))
        );
        assert!(output.is_empty());
    }

    fn record(role: Option<&str>) -> JsonValue {
        let mut fields = BTreeMap::new();
        if let Some(role) = role {
            fields.insert("role".into(), JsonValue::String(role.into()));
        }
        JsonValue::Object(fields)
    }

    #[test]
    fn reviewer_role_maps_case_insensitively() {
        assert!(is_reviewer_record(&record(Some("reviewer"))));
        assert!(is_reviewer_record(&record(Some("Reviewer"))));
        assert!(!is_reviewer_record(&record(Some("worker"))));
        assert!(!is_reviewer_record(&record(Some("leader"))));
        assert!(!is_reviewer_record(&record(None)));
        assert!(!is_reviewer_record(&JsonValue::Null));
    }

    #[test]
    fn agent_id_falls_back_to_default() {
        let empty = BTreeMap::new();
        assert_eq!(resolve_agent_id(None, &empty), "default");
        assert_eq!(resolve_agent_id(Some("a1"), &empty), "a1");
        let env = BTreeMap::from([("WEFTON_AGENT_ID".to_owned(), "env-a".to_owned())]);
        assert_eq!(resolve_agent_id(None, &env), "env-a");
    }
}
