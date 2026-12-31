#![allow(dead_code)]

#[cfg(target_os = "linux")]
use super::Prod;
#[cfg(target_os = "linux")]
use super::ext::{CliOutput, run_wefton};

/// Mark a synthetic setup sandbox as having completed authorization.
#[cfg(target_os = "linux")]
pub fn seed_settled_sandbox_authorization(root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    std::fs::write(
        root.join("sandbox/authority.json"),
        r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    std::fs::set_permissions(
        root.join("sandbox/authority.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    if store
        .get("effect-authorization", "current")
        .ok()
        .flatten()
        .is_none()
    {
        store
            .insert(
                "effect-authorization",
                &InsertRecord {
                    id: "current".into(),
                    fields: [
                        (
                            "authorizationRevision".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                1,
                            )),
                        ),
                        ("roleGrants".into(), JsonValue::Object(Default::default())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
}

#[cfg(target_os = "linux")]
impl Prod {
    pub fn run_cli(&self, args: &[&str]) -> CliOutput {
        run_wefton(self.data_dir(), args)
    }
}

/// Linux setup scans HOME when preparing the sandbox. Keep that scan inside
/// the fixture, independent of the size and contents of the developer's home.
pub fn run_installed_setup(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> std::process::Output {
    #[cfg(target_os = "linux")]
    let home = tempfile::tempdir().expect("create setup home");
    #[cfg(target_os = "linux")]
    {
        command
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", home.path());
        // Opt-in setup phase timing: a stalled setup then names the phase
        // that never ended in the captured stderr below.
        command.env("WEFTON_SETUP_TIMING", "1");
        for name in ["PATH", "TMP", "TEMP"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    super::ext::run_command_timeout(command, timeout).expect("bounded installed setup command")
}
