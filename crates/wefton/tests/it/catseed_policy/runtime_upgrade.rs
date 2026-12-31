use super::*;
use wefton_models::models_sync_exec::{
    AcpProbeResult, DiscoveryCapture, DiscoveryCaptureOutcome, DiscoveryCaptureRequest,
};

struct Answer(&'static str);

impl DiscoveryCapture for Answer {
    fn capture(
        &self,
        req: &DiscoveryCaptureRequest<'_>,
    ) -> Result<DiscoveryCaptureOutcome, WeftonError> {
        assert!(req.timeout_ms > 0 && req.max_output_bytes <= 1024 * 1024);
        if self.0 == "timeout" {
            return Ok(DiscoveryCaptureOutcome::TimedOut);
        }
        let output = match (self.0, req.argv.join(" ").as_str()) {
            ("list", "exec --list-models") => "fixture-model",
            ("list", "models") => "fixture-model\tFixture Model",
            ("list", "debug models") => r#"{"models":[{"slug":"fixture-model"}]}"#,
            ("list", "--list-models") => {
                "provider model context max-out thinking images\nfixture m-work 128K 16K no no"
            }
            ("login required", _) => "login required",
            _ => "",
        };
        Ok(DiscoveryCaptureOutcome::Exited {
            exit_code: Some(if self.0 == "error" { 1 } else { 0 }),
            stdout: output.into(),
            stderr_tail: String::new(),
        })
    }
}

impl AcpSessionProbe for Answer {
    fn probe(&self, id: &str) -> AcpProbeResult {
        if !matches!(id, "github.copilot" | "xai.grok") {
            return AcpProbeResult::NotHandled;
        }
        if self.0 != "list" {
            return AcpProbeResult::Failed {
                reason: self.0.into(),
                detail: self.0.into(),
            };
        }
        AcpProbeResult::Probed(vec![DiscoveredEntry {
            cli: id.rsplit('.').next().unwrap().into(),
            model: "fixture-model".into(),
            cli_id: "fixture-model".into(),
            efforts: vec!["high".into()],
            free: None,
            raw_observations: Vec::new(),
            probed_binary_hash: Some("a".repeat(64)),
            probed_sign_in: None,
            levels_source: None,
        }])
    }
}

fn upgrade(id: &str) {
    let h = Harness::new();
    let shipped: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../assets/runtimes/registry.json")).unwrap();
    let spec = &shipped["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["metadata"]["id"] == id)
        .unwrap()["spec"];
    let register = |version: &str, digest: &str| {
        let registry = serde_json::json!({"version":1,"runtimes":[{
            "id":id,"state":"READY","path":h.script,"spec":spec,
            "plugin_version":version,"digest":digest.repeat(64)
        }]});
        std::fs::write(h.root.join("runtimes/registry.json"), registry.to_string()).unwrap();
    };
    let read = |answer| {
        let mut executor = h.executor(ChildEnvironment::new());
        executor.capture = Arc::new(Answer(answer));
        executor.acp_session = Some(Arc::new(Answer(answer)));
        sync_setup_with_options(
            "human:tester",
            h.state.as_ref(),
            &h.registry,
            &executor,
            true,
            Duration::from_secs(1),
        )
        .unwrap()
    };
    let list = || {
        let out = crate::harness::ext::wefton_command()
            .env_clear()
            .env("HOME", &h.root)
            .env("WEFTON_RUNTIME_LIST_URL", "offline:fixture")
            .args(["models", "list", "--runtime", id, "--json", "--data-dir"])
            .arg(&h.root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    register("1.5.30", "a");
    assert_eq!(read("list").counts.added, 1);
    let before = list();
    let good = &before["models"][0];
    assert!(good["model"].is_string(), "{before}");
    register("1.6.7", "b");
    for failure in ["login required", "empty", "error", "timeout"] {
        read(failure);
        let after = list();
        let row = after["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["model"] == good["model"])
            .unwrap_or_else(|| panic!("{id} {failure}: {after}"));
        assert_eq!(row["readWithVersion"], "1.5.30", "{after}");
        assert_eq!(row["probedAtUnixSeconds"], good["probedAtUnixSeconds"]);
        assert_eq!(row["available"], true);
        assert_eq!(after["stale"], true);
    }
}

#[test]
fn muse() {
    upgrade("meta.muse");
}
#[test]
fn agy() {
    upgrade("google.agy");
}
#[test]
fn codex() {
    upgrade("openai.codex");
}
#[test]
fn pi() {
    upgrade("pi.pi");
}
#[test]
fn copilot() {
    upgrade("github.copilot");
}
#[test]
fn grok() {
    upgrade("xai.grok");
}
