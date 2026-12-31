use super::*;
#[test]
fn crartifacts_19_project_staged() {
    use crate::p11_artverify_install::{ONE, TWO, projects};
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    let root = crate::p11_artverify_prod::temp_root("project-staged");
    let state = projects(&root);
    let candidate = identity(1, "install", "verify", "exe", &["worker"]);
    let act = native_switch_actuator(
        FakeVersions::new(selection_result(candidate.clone())),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state.clone(),
        Arc::new(FakeClock::new(1)),
    );
    let intent = |project: &str| {
        let mut intent = native_intent("human:leader", None, candidate.clone(), vec![]);
        if let SwitchIntent::Native(n) = &mut intent {
            n.scope.project_id = Some(project.into());
            n.project = project.into();
            n.candidate.scope = n.scope.clone();
        }
        intent
    };
    for (project, asset) in [(ONE, "worker"), (TWO, "other")] {
        state
            .project_store(project)
            .unwrap()
            .insert(
                "wefton.native.staged",
                &InsertRecord {
                    id: "install".into(),
                    fields: BTreeMap::from([
                        (
                            "canonical_executable_identity".into(),
                            JsonValue::String("exe".into()),
                        ),
                        (
                            "asset_identities".into(),
                            JsonValue::Array(vec![JsonValue::String(asset.into())]),
                        ),
                    ]),
                },
            )
            .unwrap();
        if project == ONE {
            act.reverify_identity(&intent(ONE)).unwrap();
            assert_eq!(
                act.reverify_identity(&intent(TWO)).unwrap_err().code,
                ErrorCode::Unsupported
            );
        }
    }
    assert_eq!(
        act.reverify_identity(&intent(TWO)).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    let mut wrong = intent(ONE);
    if let SwitchIntent::Native(n) = &mut wrong {
        n.project = TWO.into();
    }
    assert!(act.reverify_identity(&wrong).is_err());
    drop((act, state));
    std::fs::remove_dir_all(root).unwrap();
}

struct Fenced(Arc<FakeLeases>);
impl LeaseStore for Fenced {
    fn read(&self, id: &str) -> Result<Option<InstallationLease>, WeftonError> {
        self.0.read(id)
    }
    fn list(&self, id: &str) -> Result<Vec<InstallationLease>, WeftonError> {
        self.0.list(id)
    }
    fn write(
        &self,
        lease: &InstallationLease,
        expected: u64,
    ) -> Result<InstallationLease, WeftonError> {
        assert_eq!(self.0.writes.lock().unwrap().len() as u64, expected);
        let mut grant = lease.clone();
        grant.fencing_revision = expected + 1;
        self.0.write(&grant, expected)
    }
    fn remove(&self, id: &str, expected: u64) -> Result<(), WeftonError> {
        assert_eq!(self.read(id)?.unwrap().fencing_revision, expected);
        self.0.remove(id, expected)
    }
}

#[test]
fn crartifacts_20_stale_clear() {
    let clock = Arc::new(FakeClock::new(100));
    let leases = FakeLeases::new();
    let candidate = identity(1, "install", "verify", "exe", &["worker"]);
    let act = native_switch_actuator(
        FakeVersions::new(selection_result(candidate.clone())),
        Arc::new(Fenced(leases.clone())),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
        clock.clone(),
    );
    let a = native_intent("human:first", None, candidate.clone(), vec![]);
    let mut b = native_intent("human:second", None, candidate, vec![switch_claim(1)]);
    if let SwitchIntent::Native(n) = &mut b {
        n.request_id = "req-next".into();
    }
    act.mark_in_flight(&a).unwrap();
    clock.advance(600);
    reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(leases.removes.lock().unwrap().len(), 1);
    act.mark_in_flight(&b).unwrap();
    let before = leases.list("openai.codex").unwrap();
    assert_eq!(before.len(), 1);
    act.clear_in_flight(&a).unwrap();
    assert_eq!(leases.list("openai.codex").unwrap(), before);
    act.clear_in_flight(&b).unwrap();
    act.clear_in_flight(&b).unwrap();
    assert_eq!(leases.removes.lock().unwrap().len(), 2);
    // While two grants overlap, clear the later one first. Even a retry
    // with the same actor, candidate and request carries a different fence.
    let make = |fence| {
        native_intent(
            "human:first",
            None,
            identity(1, "install", "verify", "exe", &["worker"]),
            vec![switch_claim(fence)],
        )
    };
    let c = make(2);
    let d = make(3);
    act.mark_in_flight(&c).unwrap();
    act.mark_in_flight(&d).unwrap();
    act.clear_in_flight(&d).unwrap();
    act.clear_in_flight(&d).unwrap();
    let left = leases.list("openai.codex").unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].fencing_revision, 3);
    act.clear_in_flight(&c).unwrap();
    assert!(leases.list("openai.codex").unwrap().is_empty());
}

struct Fractional;
impl wefton_execution_ports::clock::ClockPort for Fractional {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_micros(1_000_500)
    }
    fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        unreachable!()
    }
}
#[test]
fn crartifacts_21_switch_precision() {
    let leases = FakeLeases::new();
    let candidate = identity(1, "install", "verify", "exe", &["worker"]);
    let act = native_switch_actuator(
        FakeVersions::new(selection_result(candidate.clone())),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
        Arc::new(Fractional),
    );
    act.mark_in_flight(&native_intent("human:first", None, candidate, vec![]))
        .unwrap();
    let expiry = leases.writes.lock().unwrap()[0]
        .expires_at_utc
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    assert_eq!(expiry.subsec_nanos() % 1_000_000, 0);
    assert!(expiry.abs_diff(Duration::from_micros(601_000_500)) < Duration::from_millis(1));
}
