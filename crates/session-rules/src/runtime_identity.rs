#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIdentityInput {
    pub agent_id: Option<String>,
    pub role: Option<String>,
    pub project_name: Option<String>,
    pub worktree: Option<String>,
    pub runtime_id: Option<String>,
    pub purpose: Option<String>,
    pub in_container: bool,
    pub data_mounts: Vec<String>,
    pub project_environment_ready: bool,
    pub project_setup_dir: Option<String>,
    pub project_setup_python: Option<String>,
}

pub fn identity_text(input: &crate::runtime_identity::SessionIdentityInput) -> String {
    let shown = |value: &Option<String>| match value {
        Some(text) if !text.is_empty() => text.clone(),
        _ => "not provided".to_string(),
    };
    let in_container = input.in_container;
    let worktree = match &input.worktree {
        Some(path) if in_container && !path.is_empty() => "/work".to_string(),
        Some(path) => path.clone(),
        None => "not registered".to_string(),
    };
    let mut lines = vec![
        "Your identity".to_string(),
        format!("- agent id: {}", shown(&input.agent_id)),
        format!("- role: {}", shown(&input.role)),
        format!("- project: {}", shown(&input.project_name)),
        format!("- worktree: {worktree}"),
        format!("- runtime: {}", shown(&input.runtime_id)),
    ];
    if input.project_environment_ready {
        let dir = input
            .project_setup_dir
            .as_deref()
            .unwrap_or("/opt/project-env");
        let python = match &input.project_setup_python {
            Some(version) => format!(" (Python {version})"),
            None => String::new(),
        };
        lines.push(format!(
            "- Project test environment installed at {dir}{python}; pytest cache provider disabled."
        ));
    }
    lines.push(format!("- purpose: {}", shown(&input.purpose)));
    if in_container && !input.data_mounts.is_empty() {
        let mounts: Vec<String> = input
            .data_mounts
            .iter()
            .map(|name| format!("/data/{name}"))
            .collect();
        lines.push(format!("- External data: {}", mounts.join(", ")));
    }
    lines.push(String::new());
    lines.push("When a tool explicitly reports a missing mount or read-only Wefton policy error, ask your leader for the files you cannot access. Do not retry the denied operation.".to_string());
    if input
        .role
        .as_deref()
        .and_then(crate::role_prompts::prompt)
        .is_some()
    {
        lines.push("Follow the role profile below. The task arrives separately.".to_string());
    } else {
        lines.push("The task arrives separately.".to_string());
    }
    lines.push(String::new());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> SessionIdentityInput {
        SessionIdentityInput {
            agent_id: None,
            role: None,
            project_name: None,
            worktree: None,
            runtime_id: None,
            purpose: None,
            in_container: false,
            data_mounts: Vec::new(),
            project_environment_ready: false,
            project_setup_dir: None,
            project_setup_python: None,
        }
    }

    #[test]
    fn identity_defers_to_profile() {
        for role in ["worker", "engineer", "researcher", "dispatcher", "reviewer"] {
            let mut input = identity();
            input.role = Some(role.into());
            let text = identity_text(&input);
            assert!(
                text.trim_end()
                    .ends_with("Follow the role profile below. The task arrives separately."),
                "{role}: {text}"
            );
            for duplicate in ["VERDICT", "TASK_REPORT", "AGENT.md"] {
                assert!(!text.contains(duplicate), "{role}: {text}");
            }
        }
    }

    fn reviewer_unrun_check_reporting_ok(text: &str) -> bool {
        text.contains("which checks you could not run")
            && text.contains("each check or behavior you did not verify, with why")
            && text.contains("A PASS with no CHECK line is recorded as a read-only review.")
    }

    #[test]
    fn report_and_verdict_formats_live_in_role_profiles() {
        let limits = wefton_foundation::core_error::JsonValue::Object(Default::default());

        // The worker copies the assigned task ID. Its Git rule explains when
        // the Windows host needs a commit field.
        for (role, shape) in [
            (
                "worker",
                "TASK_REPORT <task-id>: <status> <one-sentence result>",
            ),
            (
                "engineer",
                "TASK_REPORT <task-id>: <status> <one-sentence result>",
            ),
            (
                "researcher",
                "TASK_REPORT <task-id>: <status> <one-sentence answer>",
            ),
        ] {
            let profile = crate::role_prompts::profile(role, "a1", "name", &limits).unwrap();
            let prompt = crate::role_prompts::prompt(profile).unwrap();
            assert!(prompt.contains(shape), "{role}");
            assert!(!prompt.contains("[taskId]"), "{role}");
        }
        for role in ["worker", "engineer"] {
            let profile = crate::role_prompts::profile(role, "a1", "name", &limits).unwrap();
            let prompt = crate::role_prompts::prompt(profile).unwrap();
            assert!(!prompt.contains("result> tip="), "{role}");
            assert!(prompt.contains("wefton task ask \"<need>\""), "{role}");
            assert!(!prompt.contains("BLOCKER:"), "{role}");
            assert!(
                prompt.contains("Linux reads the commit.")
                    && prompt.contains(
                        "Windows: put `tip=<SHA, 12+ hex>` in your final `TASK_REPORT` line."
                    ),
                "{role}"
            );
        }
        let profile = crate::role_prompts::profile("researcher", "a1", "name", &limits).unwrap();
        let prompt = crate::role_prompts::prompt(profile).unwrap();
        assert!(!prompt.contains("tip="), "researcher");
        let reviewer = crate::role_prompts::profile("reviewer", "a1", "name", &limits).unwrap();
        let prompt = crate::role_prompts::prompt(reviewer).unwrap();
        assert!(prompt.contains("VERDICT PASS: <reason>"));
        assert!(prompt.contains("VERDICT FAIL: <reason>"));
        assert!(prompt.contains("wefton review verdict pass|fail --reason \"<reason>\""));

        assert!(prompt.contains(
            "Say which results you observed, which you assumed, and which checks you could not run."
        ));
        assert!(prompt.contains("A command you did not run gets no CHECK line."));
        assert!(reviewer_unrun_check_reporting_ok(&prompt));
    }

    #[test]
    fn reviewer_reporting_assertions_reject_sentences_only_profile() {
        let thin = [
            "Say which results you observed, which you assumed, and which checks you could not run.",
            "A command you did not run gets no CHECK line.",
            "A PASS with no CHECK line is recorded as a read-only review.",
        ]
        .join("\n");
        assert!(!reviewer_unrun_check_reporting_ok(&thin));
    }

    #[test]
    fn identity_without_profile() {
        for role in [None, Some("none"), Some("leader"), Some("other")] {
            let mut input = identity();
            input.role = role.map(str::to_owned);
            let text = identity_text(&input);
            assert!(
                text.trim_end().ends_with("The task arrives separately."),
                "{role:?}: {text}"
            );
            assert!(!text.contains("role profile"), "{role:?}: {text}");
        }
    }

    #[test]
    fn edge_identity_empty_text_is_not_provided() {
        let mut input = identity();
        input.agent_id = Some(String::new());
        input.role = Some(String::new());
        input.project_name = Some(String::new());
        input.runtime_id = Some(String::new());
        input.purpose = Some(String::new());
        let text = identity_text(&input);
        assert!(text.contains("- agent id: not provided"));
        assert!(text.contains("- role: not provided"));
        assert!(text.contains("- project: not provided"));
        assert!(text.contains("- runtime: not provided"));
        assert!(text.contains("- purpose: not provided"));
    }

    #[test]
    fn edge_identity_whitespace_text_shown() {
        let mut input = identity();
        input.agent_id = Some("   ".to_string());
        input.role = Some("   ".to_string());
        input.project_name = Some("   ".to_string());
        input.runtime_id = Some("   ".to_string());
        input.purpose = Some("   ".to_string());
        let text = identity_text(&input);
        assert!(text.contains("- agent id:    \n"));
        assert!(text.contains("- purpose:    \n"));
        assert!(!text.contains("TASK_REPORT"));
    }

    #[test]
    fn edge_identity_non_ascii_text_shown() {
        let mut input = identity();
        input.agent_id = Some("agént-1".to_string());
        input.role = Some("ouvrier".to_string());
        input.project_name = Some("projét".to_string());
        input.runtime_id = Some("exécution".to_string());
        input.purpose = Some("révision".to_string());
        let text = identity_text(&input);
        assert!(text.contains("- agent id: agént-1"));
        assert!(text.contains("- role: ouvrier"));
        assert!(text.contains("- project: projét"));
        assert!(text.contains("- purpose: révision"));
        assert!(!text.contains("TASK_REPORT"));
        assert!(!text.contains("VERDICT"));
    }

    #[test]
    fn edge_identity_absent_fields_not_provided() {
        let text = identity_text(&identity());
        assert!(text.contains("- role: not provided"));
        assert!(text.contains("- project: not provided"));
        assert!(text.contains("- runtime: not provided"));
        assert!(text.contains("- purpose: not provided"));
    }

    #[test]
    fn edge_identity_worktree_text_forms() {
        let mut empty = identity();
        empty.worktree = Some(String::new());
        assert!(identity_text(&empty).contains("- worktree: \n"));
        let mut spaces = identity();
        spaces.worktree = Some("   ".to_string());
        assert!(identity_text(&spaces).contains("- worktree:    \n"));
        let mut non_ascii = identity();
        non_ascii.worktree = Some("/travaïl".to_string());
        assert!(identity_text(&non_ascii).contains("- worktree: /travaïl"));
    }

    #[test]
    fn edge_identity_data_mount_forms() {
        let mut none = identity();
        none.in_container = true;
        assert!(!identity_text(&none).contains("External data"));
        let mut blank = identity();
        blank.in_container = true;
        blank.data_mounts = vec![String::new()];
        assert!(identity_text(&blank).contains("- External data: /data/\n"));
        let mut non_ascii = identity();
        non_ascii.in_container = true;
        non_ascii.data_mounts = vec!["donnée".to_string()];
        assert!(identity_text(&non_ascii).contains("- External data: /data/donnée"));
        let mut duplicate = identity();
        duplicate.in_container = true;
        duplicate.data_mounts = vec!["a".to_string(), "a".to_string()];
        assert!(identity_text(&duplicate).contains("- External data: /data/a, /data/a"));
        let mut unknown = identity();
        unknown.in_container = true;
        unknown.data_mounts = vec!["zz".to_string()];
        assert!(identity_text(&unknown).contains("- External data: /data/zz"));
    }

    #[test]
    fn edge_identity_project_env_dir_forms() {
        let mut absent = identity();
        absent.project_environment_ready = true;
        assert!(identity_text(&absent).contains("installed at /opt/project-env; pytest"));
        let mut blank = identity();
        blank.project_environment_ready = true;
        blank.project_setup_dir = Some(String::new());
        assert!(identity_text(&blank).contains("installed at ; pytest"));
        let mut spaces = identity();
        spaces.project_environment_ready = true;
        spaces.project_setup_dir = Some("   ".to_string());
        assert!(identity_text(&spaces).contains("installed at    ; pytest"));
        let mut non_ascii = identity();
        non_ascii.project_environment_ready = true;
        non_ascii.project_setup_dir = Some("/opt/envé".to_string());
        assert!(identity_text(&non_ascii).contains("installed at /opt/envé; pytest"));
        let mut custom = identity();
        custom.project_environment_ready = true;
        custom.project_setup_dir = Some("/opt/x".to_string());
        assert!(identity_text(&custom).contains("installed at /opt/x; pytest"));
    }

    #[test]
    fn edge_identity_project_env_python_forms() {
        let mut without = identity();
        without.project_environment_ready = true;
        let text = identity_text(&without);
        assert!(text.contains("installed at /opt/project-env; pytest"));
        assert!(!text.contains("(Python"));
        let mut with = identity();
        with.project_environment_ready = true;
        with.project_setup_python = Some("3.12".to_string());
        assert!(identity_text(&with).contains("(Python 3.12); pytest"));
    }

    #[test]
    fn edge_identity_runtime_and_project_valid() {
        let mut input = identity();
        input.project_name = Some("example".to_string());
        input.runtime_id = Some("example.one".to_string());
        let text = identity_text(&input);
        assert!(text.contains("- project: example"));
        assert!(text.contains("- runtime: example.one"));
    }

    #[test]
    fn edge_identity_worktree_outside_container_verbatim() {
        let mut input = identity();
        input.worktree = Some("/host/tree".to_string());
        assert!(identity_text(&input).contains("- worktree: /host/tree"));
    }

    #[test]
    fn edge_identity_data_mount_whitespace() {
        let mut input = identity();
        input.in_container = true;
        input.data_mounts = vec![" ".to_string()];
        assert!(identity_text(&input).contains("- External data: /data/ \n"));
    }

    #[test]
    fn edge_identity_project_env_python_text() {
        let mut empty = identity();
        empty.project_environment_ready = true;
        empty.project_setup_python = Some(String::new());
        assert!(identity_text(&empty).contains("(Python ); pytest"));
        let mut spaces = identity();
        spaces.project_environment_ready = true;
        spaces.project_setup_python = Some("  ".to_string());
        assert!(identity_text(&spaces).contains("(Python   ); pytest"));
        let mut non_ascii = identity();
        non_ascii.project_environment_ready = true;
        non_ascii.project_setup_python = Some("é".to_string());
        assert!(identity_text(&non_ascii).contains("(Python é); pytest"));
    }
}
