//! The keys a test stores in the kernel's key store. All tests, and everything
//! beside them, share the small store of one user, so a key goes with its test.

use std::path::{Path, PathBuf};

/// The keys of one data folder. They are cleared when the test ends, also by a
/// panic. For a test that is killed every key has an end from the moment it is
/// stored: the driven binary is built for tests (`test-key-end`), which ends
/// every key it stores; a release build never ends a key from a switch.
pub struct TestKeys(PathBuf);

impl TestKeys {
    /// Make it before the first key is stored.
    pub fn of(data: &Path) -> Self {
        Self(data.to_owned())
    }

    /// The keys the kernel lists for a folder: the time left for each, `perm`
    /// for one without an end.
    pub fn time_left(data: &Path) -> Vec<String> {
        let folder = wefton_foundation::sha256_hex(data.as_os_str().as_encoded_bytes());
        let ours = format!(" wefton:{folder}:");
        let listed = std::fs::read("/proc/keys").unwrap_or_default();
        String::from_utf8_lossy(&listed)
            .lines()
            .filter(|line| line.contains(&ours))
            .filter_map(|line| line.split_whitespace().nth(3).map(str::to_owned))
            .collect()
    }

    /// A key without an end stays until the machine restarts, and takes its
    /// place in the store from every test after it.
    pub fn all_end(data: &Path) {
        let left = Self::time_left(data);
        assert!(!left.iter().any(|left| left == "perm"), "{left:?}");
    }
}

/// The program a sandboxed turn runs to show that it gets no key: it prints
/// `KEYS refused`, or what was not refused. Give it to `python3 -I -c`.
pub fn key_calls() -> String {
    let source = include_str!("key_calls.py");
    assert!(!source.contains('\''), "it is also passed in single quotes");
    format!("SOURCE = {source:?}\n{source}")
}

impl Drop for TestKeys {
    fn drop(&mut self) {
        let _ = wefton_host_state::signin_store::forget_api_keys(&self.0, &[]);
    }
}

/// The folder in which the program below stores a key and is killed.
const KILLED_IN: &str = "WEFTON_TEST_KEYS_KILLED_IN";

/// A test that was killed leaves a key with an end, and one that ended, also by
/// a panic, leaves none.
#[test]
fn the_keys_of_a_test_go_with_it() {
    use wefton_host_state::signin_store::{ApiKeyringOperation, api_keyring_operation};
    let store = |data: &Path| {
        let paste = ApiKeyringOperation::Paste(b"made-up-key-0123");
        assert!(api_keyring_operation(data, "api-route.local", paste).unwrap());
    };
    if let Some(data) = std::env::var_os(KILLED_IN) {
        let data = PathBuf::from(data);
        let _keys = TestKeys::of(&data);
        store(&data);
        std::process::abort();
    }
    if super::keyring_skip::skip_without_keyring() {
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let keys = TestKeys::of(data);
    let killed = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "harness::keyring_guard::the_keys_of_a_test_go_with_it",
        ])
        .env(KILLED_IN, data)
        .current_dir(data)
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "it was killed: {killed:?}");
    let left = TestKeys::time_left(data);
    assert_eq!(left.len(), 1, "what a killed test leaves: {left:?}");
    TestKeys::all_end(data);

    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _keys = keys;
        store(data);
        panic!("a test that fails");
    }));
    assert!(unwound.is_err());
    let status = api_keyring_operation(data, "api-route.local", ApiKeyringOperation::Status);
    assert!(!status.unwrap(), "cleared by a panic too");
}
