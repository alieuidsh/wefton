pub mod agents;
pub mod audit;
pub mod cli_command;
pub mod clock;
pub mod credentials;
pub mod exec_fixture;
pub mod filesystem;
pub mod git;
pub mod isolation;
pub mod locks;
// Reads a test-only variable, so it sits behind the test feature (on by
// default: this crate is only ever a dev-dependency).
#[cfg(feature = "test-runtime")]
pub mod made_up_home;
#[cfg(unix)]
pub mod preload;
pub mod process;
pub mod runner_guard;
pub mod sandbox_start;
pub mod slot_fixture;
pub mod snapshot_tempdir;
pub mod state;
pub mod store;
mod temp_dir;
pub mod test_lang;
pub mod testproc;

pub type Preset<F> = std::sync::Mutex<Option<Box<F>>>;

pub use agents::{FakeAgentLockHandle, FakeAgentService};
pub use audit::FakeAudit;
pub use cli_command::{
    RUNNER_AUTO_START_ENV, command_from, pin_runner_auto_start, wefton_command_from,
};
pub use clock::FakeClock;
pub use credentials::{FakeCredentialLease, FakeCredentialPort};
pub use filesystem::{FakeBoundary, FakeFilesystemPort};
pub use isolation::FakeBackend;
pub use locks::{FakeAdvisoryLock, FakeOwnedEntry, FakePinnedEntry};
pub use process::FakeProcess;
pub use runner_guard::{RunnerStopGuard, quiesce_data_dir};
pub use sandbox_start::{InView, guest_script, output_streams, started};
pub use snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};
pub use state::FakeStatePorts;
pub use store::FakeStore;
#[cfg(target_os = "linux")]
pub use temp_dir::shared_by_this_user;
pub use temp_dir::{
    ForceTempDir, Holder, TempDir, force_remove_all, holders_of, remove_test_tree,
    tree_bytes_capped, wait_for_holders_gone,
};
pub mod sign_in;
