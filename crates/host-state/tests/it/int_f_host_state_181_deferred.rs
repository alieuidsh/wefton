//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::setup_store::write_setup_private;

fn refusal(error: WeftonError, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.into()))
    );
}

#[test]
fn private_setup_write_without_consumer_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("absent");
    refusal(
        write_setup_private(&path, "private").unwrap_err(),
        "setup_private_unavailable",
    );
    assert!(!path.exists());
}

#[test]
#[cfg(not(any(windows, target_os = "linux")))]
fn protected_credentials_refuse_without_native_backend() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("absent");
    let secret = b"credential";
    assert_eq!(
        wefton_host_state::signin_store::protect_credential(secret)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    assert_eq!(
        wefton_host_state::signin_store::save_api_credential(&root, secret)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    assert!(!root.exists());
}

#[test]
fn invalid_api_credentials_are_rejected_without_storing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("absent");
    for value in [
        &b""[..],
        &b"bad\nkey"[..],
        &b"bad\rkey"[..],
        &b"bad\0key"[..],
        &b"\xff"[..],
        &[b'a'; 8193][..],
    ] {
        let error = wefton_host_state::signin_store::save_api_credential(&root, value).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(!format!("{error:?}").contains("bad"));
    }
    assert!(!root.exists());
}

#[test]
#[cfg(windows)]
fn protected_credentials_round_trip_and_refuse_hard_links() {
    use wefton_host_state::signin_store::{load_api_credential, save_api_credential};
    use wefton_state_ports::credentials::credential_reference_text;
    let dir = tempfile::tempdir().unwrap();
    let secret = b"credential-round-trip";
    assert_eq!(
        save_api_credential(&dir.path().join("missing"), secret)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let reference = save_api_credential(dir.path(), secret).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    let path = dir.path().join(credential_reference_text(&reference));
    let protected = std::fs::read(&path).unwrap();
    assert!(!protected.windows(secret.len()).any(|w| w == secret));
    assert_eq!(load_api_credential(dir.path(), &reference).unwrap(), secret);
    std::fs::write(&path, b"not base64!").unwrap();
    assert_eq!(
        load_api_credential(dir.path(), &reference)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityFailure
    );
    std::fs::write(&path, protected).unwrap();
    let extra = dir.path().join("extra-link");
    std::fs::hard_link(&path, &extra).unwrap();
    assert!(load_api_credential(dir.path(), &reference).is_err());
    std::fs::remove_file(extra).unwrap();
    let junction = dir.path().join("junction");
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    let result = load_api_credential(&junction, &reference);
    match result {
        Err(error) => assert_eq!(error.code, ErrorCode::Forbidden),
        Ok(mut value) => {
            value.fill(0);
            panic!("credential junction was followed");
        }
    }
    assert_eq!(load_api_credential(dir.path(), &reference).unwrap(), secret);

    use wefton_host_state::fs_boundary::acquire_filesystem_boundary;
    use wefton_host_state::fs_identity::checked_path;
    use wefton_state_ports::filesystem::{AcquisitionRequest, PinnedEntry};
    let root = dir.path().canonicalize().unwrap();
    let identity = checked_path(&root, false).unwrap().identity().unwrap();
    let boundary = acquire_filesystem_boundary(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: identity,
    })
    .unwrap();
    let error = boundary
        .create_symlink(std::path::Path::new("junction/file-link"), &path, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "EUNSAFE".into()
        ))
    );
    assert!(!dir.path().join("file-link").exists());
    std::fs::remove_dir(&junction).unwrap();
}
