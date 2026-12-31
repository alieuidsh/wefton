#![cfg(target_os = "linux")]

#[test]
fn usage_credential_store_keeps_launch_binding() {
    use wefton_contracts::usage_records::UsageLaunchContext;
    use wefton_foundation::core_error::ErrorCode;
    use wefton_host_state::signin_store::{credential_identity_binding, host_credential_store};
    use wefton_state_ports::credentials::CredentialPort;
    let dir = tempfile::tempdir().unwrap();
    let context = UsageLaunchContext {
        effective_os_identity: format!("uid:{}", rustix::process::geteuid().as_raw()),
        launch_context_ref: "launch".into(),
        credential_reference: None,
        access_requirements: vec![],
    };
    let binding = credential_identity_binding(dir.path(), &context, "usage").unwrap();
    let store = host_credential_store(dir.path(), vec![binding]).unwrap();
    let reference = store.save(&context, b"secret").unwrap().value;
    store
        .acquire(&reference, &context)
        .unwrap()
        .with_secret(&mut |value| {
            assert_eq!(value, b"secret");
            Ok(())
        })
        .unwrap();
    let mut wrong = context.clone();
    wrong.launch_context_ref = "other".into();
    assert_eq!(
        store.save(&wrong, b"secret").unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        store.acquire(&reference, &wrong).err().unwrap().code,
        ErrorCode::Forbidden
    );
}
