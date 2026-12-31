//! "a person or the
//! leader may allow the same vendor by adding `--override-diversity`"
//! (compose_auto_review.rs says so), so the review advice for that same
//! command must name the leader too — like the set-model/diversity
//! advice beside it already does.

#[test]
fn brk_review_override_advice_names_the_leader_too() {
    use wefton_feature_ports::launch_judge::{Unknown, advice};
    let (en, _zh) = advice(
        &Unknown {
            author: true,
            agent: "agent_x",
            runtime: "google.agy",
            model: "antigravity-default",
            set_model: true,
        },
        Some("task_1"),
        "project_p",
    );
    assert!(
        en.contains("--override-diversity --actor 'agent:<leader>|human:<name>'"),
        "leader may override, so the advice names both actors: {en}"
    );
}
