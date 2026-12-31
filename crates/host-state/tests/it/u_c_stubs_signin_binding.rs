#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::ErrorCode;
use wefton_host_state::signin_store::{
    HostCredentialStore, credential_identity_binding, host_credential_store,
};
use wefton_state_ports::credentials::{CredentialPort, credential_reference};

fn context() -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: format!("uid:{}", rustix::process::geteuid().as_raw()),
        launch_context_ref: "launch".into(),
        credential_reference: None,
        access_requirements: vec!["usage-reading".into()],
    }
}
fn open(root: &std::path::Path, context: &UsageLaunchContext) -> HostCredentialStore {
    let binding = credential_identity_binding(root, context, "test-namespace").unwrap();
    host_credential_store(root, vec![binding]).unwrap()
}
#[test]
#[rustfmt::skip]
fn filesystem_round_trip_refresh_and_reopen() {
    let dir = tempfile::tempdir().unwrap(); let ctx = context();
    let store = open(dir.path(), &ctx);
    let reference = store.save(&ctx, b"secret-roundtrip").unwrap().value;
    let mut lease = store.acquire(&reference, &ctx).unwrap();
    lease.with_secret(&mut |v| { assert_eq!(v, b"secret-roundtrip"); Ok(()) }).unwrap();
    lease.persist_refresh_token(b"refreshed-secret").unwrap();
    lease.close().unwrap(); drop(store);
    let reopened = open(dir.path(), &ctx);
    reopened.acquire(&reference, &ctx).unwrap().with_secret(&mut |v| {
        assert_eq!(v, b"refreshed-secret"); Ok(())
    }).unwrap();
    let mut other = ctx.clone(); other.launch_context_ref = "other".into();
    assert_eq!(reopened.acquire(&reference, &other).err().unwrap().code, ErrorCode::Forbidden);
}
#[test]
fn missing_is_empty_and_files_are_private() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context();
    let store = open(dir.path(), &ctx);
    let reference =
        credential_reference("WEFTON_SAVED_API_00000000000000000000000000000000").unwrap();
    assert_eq!(
        store.acquire(&reference, &ctx).err().unwrap().code,
        ErrorCode::NotFound
    );
    assert!(!dir.path().join("credentials.json").exists());
    store.save(&ctx, b"permission-secret").unwrap();
    for name in ["credentials.json", "credentials.lock"] {
        assert_eq!(
            std::fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
#[test]
#[rustfmt::skip]
fn corrupt_and_foreign_header_fail_closed_without_disclosure() {
    let dir = tempfile::tempdir().unwrap(); let ctx = context();
    let store = open(dir.path(), &ctx); let secret = "\x75niquely-sensitive-value";
    assert!(!format!("{store:?}").contains(secret)); store.save(&ctx, secret.as_bytes()).unwrap();
    let file = dir.path().join("credentials.json");
    let original = std::fs::read(&file).unwrap();
    std::fs::write(&file, format!("invalid {secret}")).unwrap();
    let error = host_credential_store(dir.path(), vec![]).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert!(!format!("{error:?}").contains(secret));
    let mut json: serde_json::Value = serde_json::from_slice(&original).unwrap();
    json["user"] = "uid:foreign".into();
    std::fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(host_credential_store(dir.path(), vec![]).unwrap_err().code, ErrorCode::Forbidden);
    json["user"] = ctx.effective_os_identity.clone().into(); json["root"] = "/foreign".into();
    std::fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(host_credential_store(dir.path(), vec![]).unwrap_err().code, ErrorCode::Forbidden);
}
