use super::*;
struct EmptyStore {
    calls: Mutex<Vec<(String, String)>>,
    body: Option<std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>>,
}
impl wefton_state_ports::store::StorePort for EmptyStore {
    fn commit_audited(
        &self,
        _: &[wefton_state_ports::store::AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        panic!("unexpected write")
    }
    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.calls
            .lock()
            .expect("test mutex")
            .push((_collection.into(), _id.into()));
        Ok(self
            .body
            .clone()
            .map(|fields| wefton_state_ports::store::StoredRecord {
                id: _id.into(),
                version: 1,
                fields,
            }))
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        unimplemented!()
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        unimplemented!()
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        unimplemented!()
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        unimplemented!()
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        unreachable!("delete: not used by this unit")
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        unimplemented!()
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        unimplemented!()
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        unimplemented!()
    }
}

struct EmptyState(EmptyStore);
impl wefton_state_ports::store::StatePorts for EmptyState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected global access")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected call")
    }
    fn project_store(
        &self,
        id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        assert_eq!(id, "s15-project");
        Ok(&self.0)
    }
}
fn empty_state() -> Arc<EmptyState> {
    Arc::new(EmptyState(EmptyStore {
        calls: Mutex::new(Vec::new()),
        body: None,
    }))
}
#[test]
fn v_empty_selection() {
    let state = empty_state();
    let scope = version().scope;
    let provider = native_version_store(state.clone(), scope.clone());
    let result = select_version(provider.as_ref(), "openai.codex").expect("empty selection");
    assert_eq!(result.status, VersionSelectionStatus::NoUsableVersion);
    assert_eq!(result.version, None);
    assert_eq!(result.scope, scope);
    assert_eq!(
        *state.0.calls.lock().expect("test mutex"),
        vec![("native-versions".into(), "openai.codex".into())]
    );
}
#[test]
fn v_empty_known_good() {
    let state = empty_state();
    let provider = native_version_store(state.clone(), version().scope);
    assert_eq!(
        provider
            .known_good("openai.codex")
            .expect("empty known good"),
        None
    );
    assert_eq!(
        *state.0.calls.lock().expect("test mutex"),
        vec![("native-versions".into(), "openai.codex".into())]
    );
}

#[test]
fn edge_provider_selection_runtime_ids() {
    let state = empty_state();
    let provider = native_version_store(state.clone(), version().scope);
    for id in ["", " ", "unknown", "版本"] {
        assert_eq!(
            provider.selection(id).expect("empty selection").status,
            VersionSelectionStatus::NoUsableVersion
        );
    }
    assert_eq!(
        *state.0.calls.lock().expect("test mutex"),
        ["", " ", "unknown", "版本"]
            .iter()
            .map(|id| ("native-versions".into(), (*id).into()))
            .collect::<Vec<_>>()
    );
}
#[test]
fn edge_provider_known_good_runtime_ids() {
    let state = empty_state();
    let provider = native_version_store(state.clone(), version().scope);
    for id in ["", " ", "unknown", "版本"] {
        assert_eq!(provider.known_good(id).expect("empty known good"), None);
    }
    assert_eq!(
        *state.0.calls.lock().expect("test mutex"),
        ["", " ", "unknown", "版本"]
            .iter()
            .map(|id| ("native-versions".into(), (*id).into()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn v_unknown_record_version_refused() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let body = std::collections::BTreeMap::from([
        (
            "record_version".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
        (
            "active_generation".into(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
        ("active".into(), JsonValue::Null),
        ("known_good".into(), JsonValue::Null),
        ("history".into(), JsonValue::Array(vec![])),
    ]);
    assert_eq!(
        serialize_version_body(&parse_version_body(&body).unwrap()).unwrap(),
        body
    );
    let provider = |body| {
        native_version_store(
            Arc::new(EmptyState(EmptyStore {
                calls: Mutex::new(Vec::new()),
                body: Some(body),
            })),
            version().scope,
        )
    };
    assert_eq!(
        provider(body.clone())
            .selection("openai.codex")
            .unwrap()
            .status,
        VersionSelectionStatus::NoUsableVersion
    );
    let mut bad = body;
    bad.insert(
        "record_version".into(),
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    let error = provider(bad).selection("openai.codex").unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert!(error.details.is_empty());
}
