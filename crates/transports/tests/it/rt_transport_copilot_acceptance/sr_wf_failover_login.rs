//! The ACP transport resolves the selected account login
//! and runs the turn with it (Linux: spawns the python fixture agent).

use super::harness::{turn, unopened_adapter};
use wefton_execution_ports::transport::TransportPort;

/// A known selected-account login runs the ACP turn with that login: the
/// spawned agent observes the login home in its environment.
#[test]
fn sr_wf_failover_acp_selected_account_login_used() {
    let dir =
        std::env::temp_dir().join(format!("wefton-failover-login-{}-acp", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture login dir");
    let (_graph, adapter, mut request) =
        unopened_adapter("env", "github.copilot", Vec::new(), Vec::<String>::new());
    request.account_login_ref = Some(dir.to_string_lossy().into_owned());
    let id = adapter.open_runtime(&request).unwrap();
    let result = adapter.send_turn(&turn(&id), &mut |_| {}).unwrap();
    assert!(result.ok, "fixture turn must succeed: {result:?}");
    let reply = result.reply.as_deref().unwrap_or_default();
    assert!(
        reply.contains(&dir.to_string_lossy().into_owned()),
        "agent must observe the selected login home, got: {reply}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
