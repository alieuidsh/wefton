use super::*;

pub fn setup() -> (Arc<dyn StatePorts>, WeftonService) {
    setup_with(Vec::new())
}

pub type ExtraRecord = (String, String, Vec<(String, JsonValue)>);

pub fn setup_with(extra: Vec<ExtraRecord>) -> (Arc<dyn StatePorts>, WeftonService) {
    use wefton_foundation::core_error::JsonNumber;
    let state = Arc::new(FakeStatePorts::new());
    let s = |x: &str| JsonValue::String(x.into());
    let row = |id: &str, fields: Vec<(&str, JsonValue)>| StoredRecord {
        id: id.into(),
        version: 1,
        fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
    };
    {
        let mut shared = shared_guard(&state.shared);
        for (collection, record) in [
            (
                "effect-authorization",
                row(
                    "current",
                    vec![
                        (
                            "authorizationRevision",
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("roleGrants", JsonValue::Object(BTreeMap::new())),
                    ],
                ),
            ),
            ("projects", row("p1", vec![])),
            (
                "agents",
                row(
                    "leader",
                    vec![
                        ("projectId", s("p1")),
                        ("role", s("leader")),
                        ("status", s("ACTIVE")),
                    ],
                ),
            ),
            (
                "agents",
                row(
                    "target",
                    vec![
                        ("projectId", s("p1")),
                        ("runtimePluginId", s("runtime.r")),
                        ("role", s("worker")),
                        ("status", s("ACTIVE")),
                    ],
                ),
            ),
            (
                "leases",
                row(
                    "p1",
                    vec![
                        ("leaderId", s("leader")),
                        ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
                        ("expiresAt", s("2099-01-01T00:00:00.000Z")),
                    ],
                ),
            ),
        ] {
            shared
                .collections
                .entry(collection.into())
                .or_default()
                .insert(record.id.clone(), record);
        }
        for (collection, id, fields) in extra {
            shared.collections.entry(collection).or_default().insert(
                id.clone(),
                StoredRecord {
                    id,
                    version: 1,
                    fields: fields.into_iter().collect(),
                },
            );
        }
    }
    let service = mk_service(
        state.clone(),
        Arc::new(FakeLocalFolderGuard::new(state.shared.clone())),
    );
    (state, service)
}
