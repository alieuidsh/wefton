use wefton_contracts::platform_policy_records::InstallationLease;
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::transport::LaunchScope;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::StatePorts;

pub struct RetainedLaunchLease<'a> {
    state: &'a dyn StatePorts,
    work: WorkIdentity,
    work_ref: String,
    lease: InstallationLease,
}
impl<'a> RetainedLaunchLease<'a> {
    pub(crate) fn new(
        state: &'a dyn StatePorts,
        work: WorkIdentity,
        work_ref: String,
        lease: InstallationLease,
    ) -> Self {
        Self {
            state,
            work,
            work_ref,
            lease,
        }
    }
    pub fn into_owned(
        self,
        state: std::sync::Arc<dyn StatePorts>,
    ) -> Result<OwnedRetainedLaunchLease, WeftonError> {
        if !std::ptr::eq(self.state, state.as_ref()) {
            return Err(unconfirmed());
        }
        Ok(OwnedRetainedLaunchLease {
            state,
            work: self.work,
            work_ref: self.work_ref,
            lease: self.lease,
        })
    }
    pub fn lease_id(&self) -> &str {
        &self.lease.lease_id
    }
    pub fn verify(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        lease: &InstallationLease,
    ) -> Result<(), WeftonError> {
        if &self.lease != lease
            || &self.work.scope != scope
            || &lease.scope != scope
            || scope.project_id.as_deref() != Some(launch.project_id.as_str())
            || self.work.project_id != launch.project_id
            || self.work.agent_id != launch.agent_id
            || self.work.session_id != launch.session_id
            || self.work.attempt_id.is_empty()
            || self.work.run_id.is_empty()
            || self.work.runtime_id != lease.runtime_id
            || self.work.owner_epoch == 0
            || self.work.owner_epoch != lease.owner_epoch
        {
            return Err(unconfirmed());
        }
        let store = self.state.project_store(&launch.project_id)?;
        if !crate::sessions::recovery_identity::verify_claimed_work(&self.work, store)? {
            return Err(unconfirmed());
        }
        Ok(())
    }
}
fn unconfirmed() -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: "retained launch ownership unconfirmed".into(),
        details: Default::default(),
    }
}

impl wefton_feature_ports::isolation::RetainedLaunchOwner for RetainedLaunchLease<'_> {
    fn work(&self) -> &WorkIdentity {
        &self.work
    }
    fn work_ref(&self) -> Option<&str> {
        Some(&self.work_ref)
    }
    fn lease_id(&self) -> &str {
        RetainedLaunchLease::lease_id(self)
    }
    fn verify(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        lease: &InstallationLease,
    ) -> Result<(), WeftonError> {
        RetainedLaunchLease::verify(self, scope, launch, lease)
    }
}

pub struct OwnedRetainedLaunchLease {
    state: std::sync::Arc<dyn StatePorts>,
    work: WorkIdentity,
    work_ref: String,
    lease: InstallationLease,
}
#[doc = "```compile_fail,E0451"]
#[doc = "use wefton_sessions::retained_launch::SessionLeaseGuard;"]
#[doc = "fn forge(guard: SessionLeaseGuard) -> SessionLeaseGuard { let SessionLeaseGuard { owner, state } = guard; SessionLeaseGuard { owner, state } }"]
#[doc = "```"]
#[doc = "```compile_fail,E0277"]
#[doc = "use wefton_sessions::retained_launch::SessionLeaseGuard;"]
#[doc = "fn forge(guard: &SessionLeaseGuard) { let _: SessionLeaseGuard = <SessionLeaseGuard as Clone>::clone(guard); }"]
#[doc = "```"]
pub struct SessionLeaseGuard {
    owner: std::sync::Arc<OwnedRetainedLaunchLease>,
    state: std::sync::atomic::AtomicU8,
}

impl std::fmt::Debug for SessionLeaseGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionLeaseGuard(<redacted>)")
    }
}

impl SessionLeaseGuard {
    pub(crate) fn from_committed(owner: OwnedRetainedLaunchLease) -> Self {
        Self {
            owner: std::sync::Arc::new(owner),
            state: std::sync::atomic::AtomicU8::new(0),
        }
    }

    pub(crate) fn owner(
        &self,
    ) -> std::sync::Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> {
        self.owner.clone()
    }

    pub fn lease(&self) -> &InstallationLease {
        &self.owner.lease
    }

    pub fn verify(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        lease: &InstallationLease,
        now: std::time::SystemTime,
    ) -> Result<(), WeftonError> {
        use wefton_contracts::retained_launch::RetainedLaunchOwner as _;
        self.owner.verify(scope, launch, lease)?;
        verify_live_lease(self.owner.state.as_ref(), &self.owner.lease, now)
    }

    pub fn release_now(self) -> Result<bool, WeftonError> {
        if self.state.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return Ok(false);
        }
        let released = release_unstarted_lease(self.owner.state.as_ref(), &self.owner.lease)?;
        self.state.store(2, std::sync::atomic::Ordering::SeqCst);
        Ok(released)
    }

    pub fn transfer_to_started(self) {
        self.state.store(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for SessionLeaseGuard {
    fn drop(&mut self) {
        if self.state.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            for _ in 0..3 {
                if release_unstarted_lease(self.owner.state.as_ref(), &self.owner.lease).is_ok() {
                    break;
                }
            }
        }
    }
}

fn verify_live_lease(
    state: &dyn StatePorts,
    lease: &InstallationLease,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let project = lease
        .scope
        .project_id
        .as_deref()
        .filter(|project| !project.is_empty())
        .ok_or_else(unconfirmed)?;
    let store = state.project_store(project)?;
    let key = lease_group_key(lease);
    let Some(record) = store.get("native-leases", &key)? else {
        return Err(unconfirmed());
    };
    let now_ms = u64::try_from(
        now.duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| unconfirmed())?
            .as_millis(),
    )
    .map_err(|_| unconfirmed())?;
    let live = match record.fields.get("leases") {
        Some(JsonValue::Array(rows)) => rows.iter().any(|row| {
            let JsonValue::Object(fields) = row else {
                return false;
            };
            let expiry = match fields.get("expires_at_utc") {
                Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
                Some(JsonValue::Number(JsonNumber::Signed(value))) => {
                    u64::try_from(*value).unwrap_or(0)
                }
                _ => 0,
            };
            fields.get("lease_id") == Some(&JsonValue::String(lease.lease_id.clone()))
                && fields.get("fencing_revision")
                    == Some(&JsonValue::Number(JsonNumber::Unsigned(
                        lease.fencing_revision,
                    )))
                && fields.get("owner_epoch")
                    == Some(&JsonValue::Number(JsonNumber::Unsigned(lease.owner_epoch)))
                && expiry > now_ms
        }),
        _ => false,
    };
    if live { Ok(()) } else { Err(unconfirmed()) }
}

fn lease_group_key(lease: &InstallationLease) -> String {
    format!("{}--{}", lease.runtime_id, lease.install_id)
}

pub(crate) fn release_unstarted_lease(
    state: &dyn StatePorts,
    lease: &InstallationLease,
) -> Result<bool, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let project = lease
        .scope
        .project_id
        .as_deref()
        .filter(|project| !project.is_empty())
        .ok_or_else(unconfirmed)?;
    let store = state.project_store(project)?;
    let key = lease_group_key(lease);
    let Some(record) = store.get("native-leases", &key)? else {
        return Ok(false);
    };
    let matches = match record.fields.get("leases") {
        Some(JsonValue::Array(rows)) => rows.iter().any(|row| {
            matches!(row, JsonValue::Object(fields) if fields.get("lease_id") == Some(&JsonValue::String(lease.lease_id.clone()))
                && fields.get("fencing_revision")
                    == Some(&JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Unsigned(lease.fencing_revision),
                    ))
                && fields.get("owner_epoch")
                    == Some(&JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Unsigned(lease.owner_epoch),
                    )))
        }),
        _ => false,
    };
    if !matches {
        return Ok(false);
    }
    let lease_id = lease.lease_id.clone();
    store.update("native-leases", &key, Some(record.version), &mut |row| {
        if let Some(JsonValue::Array(rows)) = row.fields.get_mut("leases") {
            rows.retain(|entry| {
                !matches!(entry, JsonValue::Object(fields) if fields.get("lease_id") == Some(&JsonValue::String(lease_id.clone())))
            });
        }
        Ok(Some(row.clone()))
    })?;
    Ok(true)
}

impl wefton_feature_ports::isolation::RetainedLaunchOwner for OwnedRetainedLaunchLease {
    fn work(&self) -> &WorkIdentity {
        &self.work
    }
    fn work_ref(&self) -> Option<&str> {
        Some(&self.work_ref)
    }
    fn lease_id(&self) -> &str {
        &self.lease.lease_id
    }
    fn release_after_verified_close(&self) -> Result<(), WeftonError> {
        release_unstarted_lease(self.state.as_ref(), &self.lease).map(|_| ())
    }
    fn verify(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        lease: &InstallationLease,
    ) -> Result<(), WeftonError> {
        RetainedLaunchLease {
            state: self.state.as_ref(),
            work: self.work.clone(),
            work_ref: self.work_ref.clone(),
            lease: self.lease.clone(),
        }
        .verify(scope, launch, lease)
    }
}

#[cfg(test)]
mod lease_guard_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::audit::{
        AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
        AuditVerifyOptions, SanitizedAuditEvent,
    };
    use wefton_state_ports::store::{
        AdvisoryLock, AuditedChange, DurableCommit, InsertRecord, LockOptions, StorePort,
        StoredRecord, VersionedPatch,
    };

    #[derive(Default)]
    struct FakeState {
        records: Mutex<BTreeMap<String, StoredRecord>>,
    }

    impl FakeState {
        fn leases(&self) -> Vec<String> {
            let records = self.records.lock().unwrap();
            let record = records.get("meta.muse--install").unwrap();
            match record.fields.get("leases") {
                Some(JsonValue::Array(rows)) => rows
                    .iter()
                    .filter_map(|row| match row {
                        JsonValue::Object(fields) => match fields.get("lease_id") {
                            Some(JsonValue::String(id)) => Some(id.clone()),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        }
    }

    impl StorePort for FakeState {
        fn get(&self, _: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(self.records.lock().unwrap().get(id).cloned())
        }

        fn list(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            Ok(self.records.lock().unwrap().values().cloned().collect())
        }

        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            unreachable!()
        }

        fn update(
            &self,
            _: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(id).unwrap();
            assert_eq!(Some(record.version), expected);
            let updated = mutator(&mut record.clone())?.unwrap();
            record.fields = updated.fields;
            record.version += 1;
            Ok(DurableCommit {
                value: record.clone(),
            })
        }

        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            unreachable!()
        }

        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            unreachable!()
        }

        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unreachable!()
        }

        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            unreachable!()
        }

        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            unreachable!()
        }

        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            unreachable!()
        }
    }

    impl AuditPort for FakeState {
        fn read_tail(
            &self,
            _: usize,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<AuditRecord>, WeftonError> {
            unreachable!()
        }

        fn read_since(
            &self,
            _: u64,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<AuditRecord>, WeftonError> {
            unreachable!()
        }

        fn append(
            &self,
            _: &SanitizedAuditEvent,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditRecord, WeftonError> {
            unreachable!()
        }

        fn verify(
            &self,
            _: &AuditVerifyOptions,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditVerification, WeftonError> {
            unreachable!()
        }

        fn archive(
            &self,
            _: &AuditArchiveRequest,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditArchiveResult, WeftonError> {
            unreachable!()
        }
    }

    impl StatePorts for FakeState {
        fn store(&self) -> &dyn StorePort {
            self
        }

        fn audit(&self) -> &dyn AuditPort {
            self
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }

        fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
            Ok(self)
        }
    }

    fn lease_row(lease_id: &str) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            ("lease_id".into(), JsonValue::String(lease_id.into())),
            (
                "fencing_revision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            (
                "owner_epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            (
                "expires_at_utc".into(),
                JsonValue::Number(JsonNumber::Unsigned(4_102_444_800_000)),
            ),
        ]))
    }

    fn fixture() -> (std::sync::Arc<FakeState>, SessionLeaseGuard) {
        let state = std::sync::Arc::new(FakeState::default());
        state.records.lock().unwrap().insert(
            "meta.muse--install".into(),
            StoredRecord {
                id: "meta.muse--install".into(),
                version: 1,
                fields: BTreeMap::from([
                    (
                        "record_version".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    (
                        "high_water_fence".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    (
                        "leases".into(),
                        JsonValue::Array(vec![lease_row("lease-1"), lease_row("lease-other")]),
                    ),
                ]),
            },
        );
        let scope = PlatformScope {
            os: "windows".into(),
            user_identity: "user".into(),
            data_dir_identity: "root".into(),
            project_id: Some("project".into()),
        };
        let lease = InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req".into(),
            scope: scope.clone(),
            reason_code: "reason".into(),
            lease_id: "lease-1".into(),
            runtime_id: "meta.muse".into(),
            install_id: "install".into(),
            version_identity_ref: "version-ref".into(),
            purpose: wefton_contracts::platform_policy_records::LeasePurpose::RunUse,
            owner_identity: "owner".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op".into(),
        };
        let work = WorkIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req".into(),
            scope,
            reason_code: "reason".into(),
            project_id: "project".into(),
            agent_id: "agent".into(),
            run_id: "run".into(),
            session_id: "session".into(),
            turn_id: None,
            attempt_id: "attempt".into(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "meta.muse".into(),
            mode: "one-shot".into(),
            context_identity_ref: "context".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let owner = OwnedRetainedLaunchLease {
            state: state.clone() as std::sync::Arc<dyn StatePorts>,
            work,
            work_ref: "work:run/attempt".into(),
            lease,
        };
        (state, SessionLeaseGuard::from_committed(owner))
    }

    #[test]
    fn never_started_drop_releases_only_the_matching_store_lease() {
        let (state, guard) = fixture();
        drop(guard);
        assert_eq!(state.leases(), vec!["lease-other".to_string()]);
        let records = state.records.lock().unwrap();
        let record = records.get("meta.muse--install").unwrap();
        assert_eq!(
            record.fields.get("high_water_fence"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
        );
    }

    #[test]
    fn transferred_guard_does_not_release_on_drop() {
        let (state, guard) = fixture();
        guard.transfer_to_started();
        assert_eq!(
            state.leases(),
            vec!["lease-1".to_string(), "lease-other".to_string()]
        );
    }

    #[test]
    fn live_verify_reads_the_store_and_rejects_removed_or_expired_leases() {
        let (state, guard) = fixture();
        let lease = guard.lease().clone();
        assert!(
            verify_live_lease(
                state.as_ref(),
                &lease,
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
            )
            .is_ok()
        );
        {
            let mut records = state.records.lock().unwrap();
            let record = records.get_mut("meta.muse--install").unwrap();
            if let Some(JsonValue::Array(rows)) = record.fields.get_mut("leases") {
                rows.retain(|row| {
                    !matches!(row, JsonValue::Object(fields) if fields.get("lease_id") == Some(&JsonValue::String("lease-1".into())))
                });
            }
        }
        assert!(
            verify_live_lease(
                state.as_ref(),
                &lease,
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
            )
            .is_err()
        );
        drop(guard);
        let (state, guard) = fixture();
        let lease = guard.lease().clone();
        {
            let mut records = state.records.lock().unwrap();
            let record = records.get_mut("meta.muse--install").unwrap();
            if let Some(JsonValue::Array(rows)) = record.fields.get_mut("leases") {
                for row in rows.iter_mut() {
                    if let JsonValue::Object(fields) = row {
                        fields.insert(
                            "expires_at_utc".into(),
                            JsonValue::Number(JsonNumber::Unsigned(0)),
                        );
                    }
                }
            }
        }
        assert!(
            verify_live_lease(
                state.as_ref(),
                &lease,
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
            )
            .is_err()
        );
        drop(guard);
    }

    #[test]
    fn release_now_reports_and_removes_the_lease() {
        let (state, guard) = fixture();
        assert_eq!(guard.release_now(), Ok(true));
        assert_eq!(state.leases(), vec!["lease-other".to_string()]);
    }
}
