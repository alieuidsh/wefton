use crate::task_lifecycle_fakes;
use std::collections::BTreeMap;
use task_lifecycle_fakes::FakeStore;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::similar_orders::{OrderEmbedder, render_similar, similar_orders};
use wefton_state_ports::store::{InsertRecord, StorePort};
fn s(v: &str) -> JsonValue {
    JsonValue::String(v.into())
}
fn insert(store: &FakeStore, collection: &str, id: &str, pairs: Vec<(&str, JsonValue)>) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: pairs.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            },
        )
        .unwrap();
}
fn fixture() -> FakeStore {
    use task_lifecycle_fakes::{
        HUMAN, LEAD, WORKER, WORKER_ID, fx, must_create, must_pass, report_req, req,
    };
    use wefton_messages::task_lifecycle::{close_task, report_task};
    use wefton_state_ports::store::StatePorts;
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    let template = fixture
        .state
        .store()
        .get("tasks", &task.id)
        .unwrap()
        .unwrap();
    let store = FakeStore::default();
    insert(
        &store,
        "agents",
        "a",
        vec![("role", s("worker")), ("runtimePluginId", s("codex"))],
    );
    for i in 1..=5 {
        let mut fields = template.fields.clone();
        fields.insert("projectId".into(), s("p"));
        fields.insert(
            "description".into(),
            s(if i == 3 {
                "rare quasar repair"
            } else {
                "ordinary task"
            }),
        );
        fields.insert("assignee".into(), s("a"));
        fields.insert("tier".into(), s("T1"));
        fields.insert("updatedAt".into(), s(&format!("2025-01-0{i}")));
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: format!("t{i}"),
                    fields,
                },
            )
            .unwrap();
    }
    store
}
#[test]
fn bm25_ranks_closest_first() {
    let store = fixture();
    assert_eq!(
        similar_orders(&store, "p", "rare quasar", 10, None).unwrap()[0].task_id,
        "t3"
    );
}
struct Embed(bool);
impl OrderEmbedder for Embed {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, WeftonError> {
        if !self.0 {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "fixture".into(),
                details: BTreeMap::new(),
            });
        }
        Ok((0..texts.len())
            .map(|i| {
                if i == 0 || i == 5 {
                    vec![1.0, 0.0]
                } else {
                    vec![0.0, 1.0]
                }
            })
            .collect())
    }
}
#[test]
fn embedder_used_when_available() {
    let store = fixture();
    let base = similar_orders(&store, "p", "rare quasar", 10, None).unwrap();
    assert_eq!(
        similar_orders(&store, "p", "rare quasar", 10, Some(&Embed(true))).unwrap()[0].task_id,
        "t5"
    );
    assert_eq!(
        similar_orders(&store, "p", "rare quasar", 10, Some(&Embed(false))).unwrap(),
        base
    );
}
#[test]
fn only_closed_tasks_of_project() {
    let store = fixture();
    insert(
        &store,
        "tasks",
        "open",
        vec![("projectId", s("p")), ("state", s("READY"))],
    );
    insert(
        &store,
        "tasks",
        "other",
        vec![("projectId", s("q")), ("state", s("DONE"))],
    );
    let rows = similar_orders(&store, "p", "", 10, None).unwrap();
    assert_eq!(rows.len(), 5);
    assert!(
        rows.iter()
            .all(|r| r.task_id != "open" && r.task_id != "other")
    );
}
#[test]
fn outcome_fields() {
    let store = fixture();
    store
        .update("tasks", "t3", None, &mut |r| {
            r.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            Ok(Some(r.clone()))
        })
        .unwrap();
    for (id, verdict, seconds) in [("z", "FAIL", 0), ("a", "PASS", 1)] {
        insert(
            &store,
            "quality_events",
            id,
            vec![
                ("project_id", s("p")),
                ("task_id", s("t3")),
                ("event_type", s("verdict")),
                ("verdict", s(verdict)),
                ("round", JsonValue::Number(JsonNumber::Unsigned(seconds))),
                (
                    "date",
                    JsonValue::Object(BTreeMap::from([(
                        "secs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    )])),
                ),
            ],
        );
    }
    let rows = similar_orders(&store, "p", "rare quasar", 10, None).unwrap();
    assert_eq!(rows[0].first_pass, Some(false));
    assert_eq!(rows[0].fix_rounds, 1);
    assert_eq!(rows[1].first_pass, None);
    assert_eq!(rows[1].fix_rounds, 0);
}
#[test]
fn render_similar_lines() {
    let store = fixture();
    for i in 6..=12 {
        insert(
            &store,
            "tasks",
            &format!("t{i}"),
            vec![
                ("projectId", s("p")),
                ("state", s("DONE")),
                ("description", s("other")),
            ],
        );
    }
    let rows = similar_orders(&store, "p", "rare quasar", 100, None).unwrap();
    assert_eq!(rows.len(), 10);
    assert_eq!(
        render_similar(&rows[..1]),
        "t3 | rare quasar repair | a (worker) | T1 | first pass n/a | rework 0"
    );
    assert_eq!(render_similar(&[]), "none");
}

#[test]
fn production_fields_and_ranking_edges() {
    use wefton_messages::similar_orders::{bm25_scores, cosine};
    let store = fixture();
    for id in ["", " ", "a/b", "a\\b"] {
        assert_eq!(
            similar_orders(&store, id, "", 1, None).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    let rows = similar_orders(&store, "p", "ordinary", 10, None).unwrap();
    assert_eq!(rows[0].task_id, "t5");
    assert_eq!(rows[0].runtime.as_deref(), Some("codex"));
    assert!(
        bm25_scores("rare", &["rare word".into(), "word".into()])[0]
            > bm25_scores("rare", &["rare word".into(), "word".into()])[1]
    );
    assert_eq!(cosine(&[1.0, 0.0], &[1.0, 0.0]), 1.0);
    insert(
        &store,
        "quality_events",
        "v",
        vec![
            ("project_id", s("p")),
            ("task_id", s("t5")),
            ("event_type", s("verdict")),
            ("verdict", s("PASS")),
        ],
    );
    assert_eq!(
        similar_orders(&store, "p", "ordinary", 10, None).unwrap()[0].first_pass,
        Some(true)
    );
    let mut row = rows[0].clone();
    row.title = format!("{}\n\u{202e}bad", "x".repeat(81));
    let rendered = render_similar(&[row]);
    assert_eq!(rendered.lines().count(), 1);
    assert!(rendered.contains(&"x".repeat(80)));
    assert!(!rendered.contains(&"x".repeat(81)));
}

#[test]
fn lifecycle_closed_task_uses_agent_record() {
    use task_lifecycle_fakes::{
        HUMAN, LEAD, PROJECT, WORKER, WORKER_ID, fx, must_create, must_pass, report_req, req,
    };
    use wefton_messages::task_lifecycle::{close_task, report_task};
    use wefton_state_ports::store::StatePorts;
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    fixture
        .state
        .store()
        .insert(
            "agents",
            &InsertRecord {
                id: WORKER_ID.into(),
                fields: [
                    ("role".into(), s("worker")),
                    ("runtimePluginId".into(), s("codex")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let rows =
        similar_orders(fixture.state.store(), PROJECT, "requested change", 10, None).unwrap();
    assert_eq!(rows[0].task_id, task.id);
    assert_eq!(rows[0].assignee_role, "worker");
    assert_eq!(rows[0].runtime.as_deref(), Some("codex"));
}
