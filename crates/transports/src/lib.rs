pub mod account_login;
pub mod acp_driver;
pub mod acp_manifest;
mod acp_mcp;
pub mod acp_permission;
pub mod acp_profiles;
pub mod antigravity;
pub mod captured_child;
pub mod event_queue;
pub mod framing;
pub mod meta_muse;
mod oneshot_model_flags;
pub mod pi_pi;
pub mod pty_parse;
mod retained_process;
#[cfg(target_os = "linux")]
pub use retained_process::retained_muse_process;
#[cfg(target_os = "linux")]
pub use retained_process::retained_pi_process;
#[cfg(windows)]
pub use retained_process::take_prepared_stdio;
pub mod rpc_client;
pub mod runtime_identity;
pub mod session_oneshot;
mod session_oneshot_argv;
pub use session_oneshot_argv::{
    AuthorizedMuseInvocation, PinnedMuseExpectation, authorize_muse_invocation,
};
pub mod session_rpc;
pub mod session_rpc_compact;
pub mod structured_cli;
#[cfg(feature = "test-runtime")]
pub mod test_stub;
mod tool_fact;
pub mod turn_usage;
pub mod windows_login;
pub mod xai_grok;
pub mod xport_a2a;
pub mod xport_native_rpc;

#[cfg(all(test, target_os = "linux"))]
mod retained_integration_tests;

mod session_oneshot_turn;

// Compile the process-double suites with access to test-only constructors.
#[cfg(test)]
extern crate self as wefton_transports;
#[cfg(test)]
include!("../tests/it/transport_cases.rs");

mod vendor_diagnostic;
