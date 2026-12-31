#[path = "auto_wake.rs"]
mod auto_wake;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "support/auto_wake_fixture.rs"]
mod auto_wake_fixture;
#[path = "auto_wake_poll.rs"]
mod auto_wake_poll;
#[path = "b2d_wake_policy.rs"]
mod b2d_wake_policy;
#[path = "b2d_wake_policy_delegate.rs"]
mod b2d_wake_policy_delegate;
#[cfg(target_os = "linux")]
#[path = "support/git_repo.rs"]
mod git_repo;
#[path = "lock06_step06_real.rs"]
mod lock06_step06_real;
#[path = "probescope_step06_real.rs"]
mod probescope_step06_real;
#[path = "retained_handoff_real.rs"]
mod retained_handoff_real;
#[path = "runner_command_real.rs"]
mod runner_command_real;
#[path = "u_n01_app_entry.rs"]
mod u_n01_app_entry;
#[cfg(target_os = "linux")]
#[path = "support/wake_review_delivery.rs"]
mod wake_review_delivery;

#[cfg(target_os = "linux")]
fn installed_wefton() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_wefton") {
        return path.into();
    }
    let executable = std::env::current_exe().expect("locate the wefton test executable");
    executable
        .parent()
        .and_then(std::path::Path::parent)
        .expect("locate the cargo profile directory")
        .join(format!("wefton{}", std::env::consts::EXE_SUFFIX))
}

use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_transports::session_rpc::ReviewedCodexIdentity;

static REVIEWED_IDENTITIES: Mutex<BTreeMap<String, ReviewedCodexIdentity>> =
    Mutex::new(BTreeMap::new());

pub(crate) fn reviewed_identity(data_dir_identity: &str) -> Option<ReviewedCodexIdentity> {
    REVIEWED_IDENTITIES
        .lock()
        .ok()?
        .get(data_dir_identity)
        .cloned()
}

#[cfg(target_os = "linux")]
struct ReviewedOverride(String);

#[cfg(target_os = "linux")]
impl ReviewedOverride {
    fn bind(root: &std::path::Path, identity: ReviewedCodexIdentity) -> Self {
        let scope = wefton_host_state::platform_scope::platform_scope(root).unwrap();
        REVIEWED_IDENTITIES
            .lock()
            .unwrap()
            .insert(scope.data_dir_identity.clone(), identity);
        Self(scope.data_dir_identity)
    }
}

#[cfg(target_os = "linux")]
impl Drop for ReviewedOverride {
    fn drop(&mut self) {
        REVIEWED_IDENTITIES.lock().unwrap().remove(&self.0);
    }
}
