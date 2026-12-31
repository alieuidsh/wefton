//! A runner round keeps the project store open across its writes, so that each
//! record does not pay for closing and reopening the journal.
#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_feature_ports::commands::GlobalContext;
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT: &str = "project_90000000000000000000000000000911";

struct ProjectState(Arc<dyn StatePorts>);

impl StatePorts for ProjectState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.0.project_store(PROJECT).unwrap()
    }
    fn project_store(
        &self,
        id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        self.0.project_store(id)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
}

#[test]
fn runner_round_keeps_the_journal_between_its_writes() {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().to_path_buf();
    std::fs::create_dir(data.join("locks")).unwrap();
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap()),
    ));
    let context = GlobalContext {
        data_dir: data.clone(),
        data_source: "flag".into(),
        project: Some(PROJECT.into()),
        actor: Some("human:test".into()),
        json_output: true,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories();
    let services = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose runner: {:?}", error.cause));
    let execution = services.execution_inputs().unwrap();

    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: "agent_90000000000000000000000000000912".into(),
                fields: Default::default(),
            },
        )
        .unwrap();

    // The maintenance pass runs inside the round: it writes one record there
    // and looks whether the journal outlives the write.
    let kept = Arc::new(AtomicBool::new(false));
    let seen = kept.clone();
    let store_state = state.clone();
    let journal = data.join("projects").join(PROJECT).join("wefton.db-wal");
    let runner = runner_service(
        Arc::new(ProjectState(state)),
        execution.backend.clone(),
        services.handles(),
        Arc::new(crate::harness::lock_loss_support::FixedClock::default()),
        execution.probe.clone(),
        Arc::new(wefton_process::native_runner_host(None).unwrap()),
        execution.process.clone(),
    )
    .with_maintenance(Arc::new(move |_| {
        let store = store_state.project_store(PROJECT)?;
        store.insert(
            "running",
            &InsertRecord {
                id: "probe".into(),
                fields: Default::default(),
            },
        )?;
        let bytes = std::fs::metadata(&journal).map_or(0, |meta| meta.len());
        seen.store(bytes > 0, Ordering::Relaxed);
        store.delete("running", "probe", None)?;
        Ok(())
    }));
    let request = RunnerRequest {
        project_id: PROJECT.into(),
        actor: "human:test".into(),
        once: true,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    };
    run_runner_once(&runner, &request).unwrap();
    assert!(
        kept.load(Ordering::Relaxed),
        "the round closed the journal after a single write"
    );
}
