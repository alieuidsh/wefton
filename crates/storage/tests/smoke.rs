#[test]
fn smoke() {
    let _ = std::any::type_name::<wefton_storage::st_audit_log::AuditLogOptions>();
    let _ = std::any::type_name::<wefton_storage::st_backup::BackupKey>();
    let _ = std::any::type_name::<wefton_storage::st_state_files::RuntimeStateFilesConfig>();
    let _ = std::any::type_name::<wefton_storage::st_store::FileStoreOptions>();
}
