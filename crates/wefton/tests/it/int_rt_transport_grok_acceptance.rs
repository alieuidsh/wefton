//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use crate::int_rt_transport_grok_support;
use int_rt_transport_grok_support::*;
use std::sync::Arc;
use wefton_contracts::turn_contract::*;
#[test]
fn grok_profile_argv_reaches_retained_process() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for (write, explicit) in [(false, false), (true, false), (false, true)] {
        let boundary = Arc::new(Boundary::default());
        let mut opening = opening(Some(boundary.clone()), write);
        if explicit {
            opening.model = wefton_contracts::wire_model::WireModelId::resolve(
                opening.runtime_id.as_str(),
                &[],
                Some("test-model"),
            );
            opening.effort = Some("low".into());
        }
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        assert_eq!(boundary.count(), 0);
        let outcome = router.send_turn(&turn(&id), &mut |_| {});
        assert!(outcome.is_ok(), "turn returned / 回合已回傳");
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::Completed);
        assert!(result.ok);
        assert_eq!(result.reply.as_deref(), Some("Hello, world!"));
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.count(), 1, "retained process only / 僅保留程序");
        let requests = boundary.requests.lock().unwrap();
        assert_eq!(requests[0].command, "grok");
        assert_eq!(requests[0].cwd, std::path::Path::new("/work"));
        let mut argv = vec![];
        if explicit {
            argv.extend(["-m", "test-model", "--effort", "low"]);
        }
        argv.extend([
            "-p",
            "hello",
            "--output-format",
            "streaming-json",
            "--always-approve",
        ]);
        assert_eq!(requests[0].argv, argv, "exact catalog argv / 完整目錄參數");
    }
}

#[test]
fn grok_profile_environment_reaches_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let outcome = router.send_turn(&turn(&id), &mut |_| {});
    let result = outcome.unwrap();
    assert!(result.ok);
    let asset: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../assets/runtimes/runtime_records.json"
    ))
    .unwrap();
    let rows: Vec<_> = asset["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["runtime_id"] == "xai.grok")
        .collect();
    assert_eq!(rows.len(), 1);
    let row = rows[0].clone();
    let requests = boundary.requests.lock().unwrap();
    for (key, value) in row["env_fixes"].as_object().unwrap() {
        assert_eq!(
            requests[0].environment.get(key).map(String::as_str),
            value.as_str(),
            "catalog environment / 目錄環境: {key}"
        );
    }
    assert!(
        !requests[0]
            .environment
            .keys()
            .any(|key| key.contains("TOKEN") || key.contains("API_KEY") || key.contains("SECRET")),
        "no credential synthesized / 未合成憑證"
    );
    assert_eq!(requests.len(), 1);
}

#[test]
fn grok_logged_out_is_auth_failure() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for (stdout, exit, auth) in [
        (
            include_str!("../../../transports/tests/it/fixtures/rt22/not_logged_in.jsonl"),
            1,
            true,
        ),
        ("unrelated failure\n", 7, false),
    ] {
        let boundary = Arc::new(Boundary {
            stdout: stdout.into(),
            exit: Exit::Code(exit),
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let outcome = router.send_turn(&turn(&id), &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert!(!result.ok);
        assert_eq!(result.exit_code, Some(exit));
        if auth {
            // The transport names the exit; the typed error event's
            // message travels masked in the detail, and the one table
            // reads auth from it, never from the stdout blob.
            assert!(
                result.reason.as_deref().unwrap().starts_with("ExitCode"),
                "exit reason / 離開原因: {:?}",
                result.reason
            );
            assert_eq!(result.failure_class, Some(FailureClass::AuthFailed));
            let detail = result.failure_detail.as_deref().unwrap();
            assert!(
                detail.contains("Not signed in"),
                "error object message kept / 錯誤訊息保留: {detail:?}"
            );
            assert_eq!(
                wefton_session_rules::runtime_failure::classify_fault(
                    &wefton_contracts::vendor_fault::VendorFault::from_turn(&result)
                )
                .class,
                FailureClass::AuthFailed,
                "auth cause / 認證原因"
            );
        } else {
            assert!(result.reason.as_deref().unwrap().starts_with("ExitCode"));
            assert_eq!(
                result.failure_detail.as_deref().map(str::trim),
                Some("unrelated failure")
            );
            assert_eq!(
                wefton_session_rules::runtime_failure::classify_fault(
                    &wefton_contracts::vendor_fault::VendorFault::from_turn(&result)
                )
                .class,
                FailureClass::Unknown
            );
        }
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_registry_preserves_other_runtimes() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let ids: Vec<_> = transports.iter().map(|t| t.runtime_id().unwrap()).collect();
    assert_eq!(ids.iter().filter(|id| **id == "xai.grok").count(), 1);
    let mut expected_ids = vec![
        "openai.codex",
        "meta.muse",
        "xai.grok",
        "pi.pi",
        "github.copilot",
    ];
    // Under test-runtime the composed list also carries the test stub router.
    if cfg!(feature = "test-runtime") {
        expected_ids.push(wefton_transports::test_stub::TEST_STUB_RUNTIME_ID);
    }
    assert_eq!(ids, expected_ids);
    let asset: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../assets/runtimes/runtime_records.json"
    ))
    .unwrap();
    let mut profiles: Vec<_> = asset["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runtime_id"].as_str().unwrap())
        .collect();
    profiles.sort();
    assert_eq!(
        profiles,
        vec![
            "github.copilot",
            "google.agy",
            "meta.muse",
            "openai.codex",
            "pi.pi",
            "xai.grok"
        ]
    );
    let opening = opening(Some(Arc::new(Boundary::default())), false);
    let outcome = router.open_runtime(&opening);
    assert!(outcome.is_ok());
}
