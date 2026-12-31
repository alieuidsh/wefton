#![allow(dead_code)]
pub fn token(project: &str, actor: &str) -> wefton_feature_ports::usage::AdmissionToken {
    wefton_feature_ports::usage::__mint_from_session_grant(
        project,
        actor,
        &wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "v1".into(),
            schema_version: 1,
            request_id: "r".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "u".into(),
                data_dir_identity: "d".into(),
                project_id: Some(project.into()),
            },
            reason_code: "work".into(),
            project_id: project.into(),
            agent_id: "a1".into(),
            run_id: "run".into(),
            session_id: "s".into(),
            turn_id: Some("t".into()),
            attempt_id: "w1".into(),
            request_message_ids: vec!["m1".into()],
            task_ids: vec![],
            runtime_id: "runtime.r".into(),
            mode: "agent".into(),
            context_identity_ref: "ctx".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
    )
}

use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{self as st, project_lock::ProjectLock};
struct Lock;
impl st::AdvisoryLock for Lock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
struct LockStore;
#[rustfmt::skip]
impl st::StorePort for LockStore {
    fn get(&self, _: &str, _: &str) -> Result<Option<st::StoredRecord>, WeftonError> { panic!("unexpected") }
    fn list(&self, _: &str, _: &dyn Fn(&st::StoredRecord)->bool) -> Result<Vec<st::StoredRecord>, WeftonError> { panic!("unexpected") }
    fn insert(&self, _: &str, _: &st::InsertRecord) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> { panic!("unexpected") }
    fn update(&self, _: &str, _: &str, _: Option<u64>, _: &mut dyn FnMut(&mut st::StoredRecord)->Result<Option<st::StoredRecord>,WeftonError>) -> Result<st::DurableCommit<st::StoredRecord>,WeftonError> { panic!("unexpected") }
    fn update_many(&self, _: &str, _: &[st::VersionedPatch]) -> Result<st::DurableCommit<Vec<st::StoredRecord>>,WeftonError> { panic!("unexpected") }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<st::DurableCommit<bool>,WeftonError> { panic!("unexpected") }
    fn prune(&self, _: &str, _: &dyn Fn(&st::StoredRecord)->bool, _: bool) -> Result<Vec<String>,WeftonError> { panic!("unexpected") }
    fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&st::StoredRecord)->bool, _: &mut dyn FnMut(&st::StoredRecord)->Result<st::InsertRecord,WeftonError>) -> Result<st::DurableCommit<Vec<String>>,WeftonError> { panic!("unexpected") }
    fn commit_audited(&self, _: &[st::AuditedChange], _: &[st::AuditObligation]) -> Result<st::DurableCommit<()>,WeftonError> { panic!("unexpected") }
    fn acquire_file_lock(&self, _: &std::path::Path, _: &st::LockOptions) -> Result<Box<dyn st::AdvisoryLock>,WeftonError> { Ok(Box::new(Lock)) }
}
pub fn lock(project: &str) -> ProjectLock {
    ProjectLock::acquire(&LockStore, project).unwrap()
}
