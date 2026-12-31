//! ACCEPTANCE:

#[cfg(target_os = "linux")]
use crate::harness;

#[cfg(target_os = "linux")]
#[test]
fn sr_rp_03_retired_cursor_and_remaining_routes() {
    let h = harness::Prod::new();
    let transports = h.runtime_transports();
    assert!(
        !transports
            .iter()
            .any(|t| t.runtime_id() == Some("cursor.cursor"))
    );
    assert!(h.routed_runtime_id("cursor.cursor").is_err());
    for id in ["openai.codex", "meta.muse", "xai.grok", "pi.pi"] {
        assert_eq!(h.routed_runtime_id(id).unwrap(), id);
    }
}

#[cfg(windows)]
#[test]
fn sr_rp_03_windows_retired_cursor_and_remaining_routes() {
    assert_windows_routes();
}

#[cfg(windows)]
pub(crate) fn assert_windows_routes() {
    let dir = tempfile::tempdir().unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "windows".into(),
    };
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|failure| panic!("compose failed: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    assert!(
        !transports
            .iter()
            .any(|t| t.runtime_id() == Some("cursor.cursor"))
    );
    assert!(
        wefton_sessions::session_command::transport_map::select(transports, "cursor.cursor")
            .is_err()
    );
    for id in ["openai.codex", "meta.muse", "xai.grok", "pi.pi"] {
        assert_eq!(
            wefton_sessions::session_command::transport_map::select(transports, id)
                .unwrap()
                .runtime_id(),
            Some(id)
        );
    }
}
