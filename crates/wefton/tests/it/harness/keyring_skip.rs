//! The one way a test may leave early because this host has no key store.

/// True where the kernel keeps no keys for this user, as inside some
/// containers. Says so on a line starting `KEYRING-SKIP`, and fails instead
/// where real things are required (`WEFTON_REQUIRE_REAL_BWRAP=1`).
pub fn skip_without_keyring() -> bool {
    use std::io::Write;
    use wefton_host_state::signin_store::{ApiKeyringOperation, api_keyring_operation};
    let data = tempfile::tempdir().unwrap();
    let probe = |operation| api_keyring_operation(data.path(), "api-route.probe", operation);
    // Beside the other tests a full key store is a matter of a moment.
    for _ in 0..10 {
        if probe(ApiKeyringOperation::Paste(b"probe-0123456789")).is_ok() {
            let _ = probe(ApiKeyringOperation::Delete);
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("?");
    assert!(
        std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
        "WEFTON_REQUIRE_REAL_BWRAP=1 but the kernel keeps no key for this user: {test} needs one"
    );
    let _ = writeln!(
        std::io::stderr(),
        "KEYRING-SKIP {test}: the kernel keeps no key for this user"
    );
    true
}
