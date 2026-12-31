//! ACCEPTANCE:

#[cfg(windows)]
#[test]
fn rework_request_keeps_the_original_git_base() {
    use super::role_workflow_e2e_review::{
        report_for_initial_review,
        role_workflow_support::{
            dispatch_fixture::{LEAD, PROJECT, WORKER_ID},
            e2e_dispatch_graph, s,
        },
    };
    use wefton_feature_ports::review::ReviewService;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StatePorts;

    let (fixture, id, _graph, handles, temp) = e2e_dispatch_graph(LEAD);
    report_for_initial_review(&fixture, &id, &handles, &temp);
    handles
        .record_review(&id, "agent:r2", "r2", "FAIL", Some("repair"), None)
        .unwrap();
    let messages = fixture
        .state
        .project_store(PROJECT)
        .unwrap()
        .list("messages", &|row| {
            row.fields.get("to") == Some(&s(WORKER_ID))
        })
        .unwrap();
    let requests: Vec<_> = messages
        .iter()
        .filter_map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) if body.get("kind") == Some(&s("rework_request")) => {
                body.get("text")
            }
            _ => None,
        })
        .collect();
    let [JsonValue::String(notice)] = requests.as_slice() else {
        panic!("expected one rework request to the worker, found {requests:?}");
    };
    assert!(
        notice.contains("Stage the repair and use `git commit --amend` to keep one commit directly on the original task base."),
        "{notice}"
    );
    assert!(
        notice.contains("請將修正加入暫存區，使用 `git commit --amend` 更新上一筆提交，讓原任務的 Git 基底仍是唯一父提交。"),
        "{notice}"
    );
}
