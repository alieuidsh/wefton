use std::sync::Arc;
use std::time::Duration;
use wefton_feature_ports::{commands::GlobalContext, compose::ServiceHandles};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{FilesystemPort, LocalFolderGuard};

pub(crate) fn state_inputs(
    context: &GlobalContext,
    _services: &Arc<ServiceHandles>,
) -> Result<wefton_cli::compose::StateFactoryOutput, WeftonError> {
    open(context, false)
}

pub(crate) fn preview_inputs(
    context: &GlobalContext,
    _services: &Arc<ServiceHandles>,
) -> Result<wefton_cli::compose::StateFactoryOutput, WeftonError> {
    open(context, true)
}

pub(crate) fn read_only_state(
    context: &GlobalContext,
) -> Result<Arc<dyn wefton_state_ports::store::StatePorts>, WeftonError> {
    Ok(open(context, true)?.0.state)
}

fn open(
    context: &GlobalContext,
    preview: bool,
) -> Result<wefton_cli::compose::StateFactoryOutput, WeftonError> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store, storage_state_ports};
    let root = &context.data_dir;
    let guard = Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    guard.assert_local_folder(root)?;
    let filesystem = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(
        root,
    )?);
    // Opening the live credential store creates a lock even before any reads.
    let credentials: Box<dyn wefton_state_ports::credentials::CredentialPort> = if preview {
        Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials)
    } else {
        Box::new(wefton_host_state::signin_store::host_credential_store(
            root,
            vec![],
        )?)
    };
    // Pinned: nothing this command does remakes a gone data root; only
    // first use, setup and restore create it.
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = open_audit_log(AuditLogOptions {
        file: root.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let state = Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(filesystem.as_ref().clone()),
        credentials,
    ));

    let state: Arc<dyn wefton_state_ports::store::StatePorts> = if preview {
        Arc::new(wefton_maintenance::ops_read_only::ReadOnlyStatePorts::new(
            state,
        ))
    } else {
        let relay =
            wefton_storage::st_obligation_relay::prepare_command(&state).or_else(|error| {
                // Relay can now refuse a linked locks directory before bootstrap.
                // Preserve the host's boundary diagnostic on that path.
                if error.code == wefton_foundation::core_error::ErrorCode::Forbidden {
                    filesystem
                        .checked_path(&root.join("locks"), true)?
                        .close()?;
                }
                Err(error)
            })?;
        crate::red_list_command::recover(state.as_ref(), root);
        for failure in &relay.failed {
            wefton_foundation::eprintln_clean!(
                "audit relay pending in {}: {:?} ({})",
                failure.scope,
                failure.keys,
                wefton_storage::st_obligation_relay::relay_diagnostic(
                    &failure.reason,
                    failure.sqlite.as_ref()
                )
            );
        }
        for project in &relay.unreadable {
            wefton_foundation::eprintln_clean!(
                "audit relay could not read project {}: {}",
                project.project_id,
                wefton_storage::st_obligation_relay::relay_diagnostic(
                    &project.reason,
                    project.sqlite.as_ref()
                )
            );
        }
        state
    };
    let tokens = Arc::new(wefton_host_state::agent_tokens::host_agent_tokens(root));
    Ok((
        wefton_state_ports::compose::StateInputs {
            state,
            filesystem,
            folder_guard: guard,
            token_issuer: tokens.clone(),
            token_verifier: tokens,
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: root.clone(),
        },
        Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };
    use wefton_state_ports::store::InsertRecord;

    #[test]
    fn builds_real_project_store_under_selected_root() {
        let root = tempfile::tempdir().unwrap();
        let context = GlobalContext {
            data_dir: root.path().into(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let handles = Arc::new(service_handles(&graph));
        let (inputs, _) = state_inputs(&context, &handles).unwrap();
        let id = "project_0000000000000000000000000000000a";
        inputs
            .state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: id.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let project_store = inputs.state.project_store(id).unwrap();
        assert_eq!(inputs.state.store().data_root(), Some(root.path()));
        assert_eq!(project_store.data_root(), Some(root.path()));
        assert_eq!(inputs.data_dir, root.path());
    }

    #[test]
    fn r11b_state_inputs_relays_on_open() {
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::audit::sanitize_audit_event;
        use wefton_state_ports::store::{AuditObligation, AuditedChange, StatePorts};
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        std::fs::create_dir_all(dir.join("locks")).unwrap();
        let key = "audit.obligation/6131".to_string();
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.clone()),
        )]));
        let event = sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        {
            let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).unwrap();
            let credentials =
                wefton_host_state::signin_store::host_credential_store(&dir, vec![]).unwrap();
            let crashed = storage_state_ports(
                open_file_store(FileStoreOptions {
                    dir: dir.clone(),
                    lock_timeout: Duration::from_secs(10),
                    max_cache_bytes: 0,
                }),
                open_audit_log(AuditLogOptions {
                    file: dir.join(wefton_foundation::AUDIT_LOG_FILE),
                    lock_timeout: Duration::from_secs(10),
                    max_segment_bytes: 1,
                }),
                Box::new(filesystem),
                Box::new(credentials),
            );
            let outcome = crashed.store().commit_audited(
                &[AuditedChange::Insert {
                    collection: "projects".into(),
                    record: InsertRecord {
                        id: "project_0000000000000000000000000000000b".into(),
                        fields: Default::default(),
                    },
                }],
                &[AuditObligation {
                    key: key.clone(),
                    after_seq: 0,
                    event,
                }],
            );
            assert!(outcome.is_err());
            assert!(
                crashed
                    .store()
                    .get("audit-obligations", &key)
                    .unwrap()
                    .is_some()
            );
        }
        let context = GlobalContext {
            data_dir: dir,
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let handles = Arc::new(service_handles(&graph));
        let (inputs, _) = state_inputs(&context, &handles).unwrap();
        assert!(
            inputs
                .state
                .store()
                .get("audit-obligations", &key)
                .unwrap()
                .is_none()
        );
        let logged = inputs.state.audit().read_since(0, &mut |_| {}).unwrap();
        assert_eq!(logged.len(), 1);
        assert_eq!(logged[0].data, data);
        let (again, _) = state_inputs(&context, &handles).unwrap();
        assert_eq!(
            again
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .unwrap()
                .len(),
            1
        );
    }
}
