#![cfg(target_os = "linux")]
use crate::int_rt_transport_grok_support;
use int_rt_transport_grok_support::*;
use std::{sync::Arc, time::Instant};
use wefton_contracts::turn_contract::{CleanupStatus, TurnStatus};

#[test]
#[ignore]
fn real_call_smoke_grok() {
    if std::env::var("WEFTON_REAL_SMOKE").as_deref() != Ok("1") {
        println!("Grok live smoke skipped / 已略過 Grok 實際冒煙測試");
        return;
    }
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
    assert!(
        std::path::Path::new("/work").is_dir()
            && std::path::Path::new("/auth").is_dir()
            && std::path::Path::new("/home/agent").is_dir(),
        "OPS runtime mounts required / 需要 OPS 執行環境掛載"
    );
    assert!(
        std::fs::File::open("/auth/auth.json").is_ok(),
        "readable existing auth required / 需要可讀取的既有認證"
    );
    assert_eq!(
        std::fs::read_link("/home/agent/.grok/auth.json")
            .ok()
            .as_deref(),
        Some(std::path::Path::new("/auth/auth.json")),
        "auth link required / 需要認證連結"
    );
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(context.data_dir.join("state-write-check"))
            .is_ok(),
        "writable data required / 需要可寫資料目錄"
    );
    assert!(
        tempfile::tempfile_in("/home/agent").is_ok(),
        "writable state required / 需要可寫狀態目錄"
    );
    let executable = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|p| p.join("grok"))
        .find(|p| p.is_file());
    assert!(
        executable.is_some(),
        "installed grok required / 需要已安裝的 grok"
    );
    let boundary = Arc::new(Boundary {
        delegate: Some(Arc::new(
            wefton_process::tree_supervision::native_tree_supervisor(false),
        )),
        ..Default::default()
    });
    let mut opening = opening(Some(boundary.clone()), false);
    opening.cwd = "/work".into();
    opening.deadline = future(120_000);
    let opened = router.open_runtime(&opening);
    assert!(opened.is_ok(), "Grok opening available / Grok 開啟可用");
    let id = opened.unwrap();
    let mut request = turn(&id);
    request.text = "Reply with the single word GROK_SMOKE_OK.".into();
    request.deadline = future(120_000);
    let started = Instant::now();
    let outcome = router.send_turn(&request, &mut |_| {});
    assert!(outcome.is_ok(), "Grok turn returned / Grok 回合已回傳");
    let result = outcome.unwrap();
    println!(
        "Grok outcome / Grok 結果: status={:?} elapsed_ms={} exit={:?} cleanup={:?}",
        result.status,
        started.elapsed().as_millis(),
        result.exit_code,
        result.cleanup
    );
    assert_eq!(boundary.count(), 1);
    let requests = boundary.requests.lock().unwrap();
    assert_eq!(requests[0].command, "grok");
    assert_eq!(
        requests[0].argv,
        [
            "-p",
            &request.text,
            "--output-format",
            "streaming-json",
            "--always-approve"
        ]
    );
    assert!(result.ok);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.exit_code, Some(0));
    assert!(
        result
            .reply
            .as_deref()
            .is_some_and(|s| !s.is_empty() && s.contains("GROK_SMOKE_OK"))
    );
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(
        router.drain(&close(&id)).cleanup,
        CleanupStatus::VerifiedStopped
    );
}
