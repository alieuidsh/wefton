use super::CandidateScope;

fn scope(project_id: &str, agent_id: &str, task_id: &str, report_revision: u64) -> CandidateScope {
    CandidateScope {
        project_id: project_id.into(),
        agent_id: agent_id.into(),
        task_id: task_id.into(),
        report_revision,
    }
}

#[test]
fn candidate_ref_accepts_ref_safe_component_ids() {
    assert_eq!(
        scope(
            "proj-demo",
            "worker-1",
            "task_00000000000000000000000000000003",
            2
        )
        .candidate_ref()
        .unwrap(),
        "refs/wefton/candidates/proj-demo/task_00000000000000000000000000000003/r2"
    );
    assert_eq!(
        scope(
            "proj_00000000000000000000000000000001",
            "agent_00000000000000000000000000000002",
            "task_00000000000000000000000000000003",
            1
        )
        .candidate_ref()
        .unwrap(),
        "refs/wefton/candidates/proj_00000000000000000000000000000001/task_00000000000000000000000000000003/r1"
    );
}

#[test]
fn candidate_ref_refuses_ref_injection_and_zero_revision() {
    let task = "task_00000000000000000000000000000003";
    for bad in [
        "",
        "../main",
        "a/b",
        "a..b",
        ".hidden",
        "trailing.",
        "name.lock",
        "UPPER",
        "a b",
        "a:b",
        "a\\b",
    ] {
        assert!(
            scope(bad, "worker-1", task, 1).candidate_ref().is_err(),
            "{bad:?}"
        );
        assert!(
            scope("proj-demo", bad, task, 1).candidate_ref().is_err(),
            "{bad:?}"
        );
        assert!(
            scope("proj-demo", "worker-1", bad, 1)
                .candidate_ref()
                .is_err(),
            "{bad:?}"
        );
    }
    assert!(
        scope("proj-demo", "worker-1", task, 0)
            .candidate_ref()
            .is_err()
    );
}
