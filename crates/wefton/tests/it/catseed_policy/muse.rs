use super::*;
use wefton_agents::agent_lifecycle::validate_spawn_model;
use wefton_model_rules::model_policy::{ModelPolicy, decode_model_policy};

fn register(h: &Harness, state: &str) {
    let shipped: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../assets/runtimes/registry.json")).unwrap();
    let muse = shipped["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["metadata"]["id"] == "meta.muse")
        .unwrap();
    let registry = serde_json::json!({"version": 1, "runtimes": [{
        "id": "meta.muse", "state": state, "path": h.script, "spec": muse["spec"]
    }]});
    std::fs::write(h.root.join("runtimes/registry.json"), registry.to_string()).unwrap();
}

fn policy(h: &Harness) -> ModelPolicy {
    decode_model_policy(&JsonValue::Object(h.policy_row().unwrap().fields)).unwrap()
}

#[test]
fn muse_help_uses_only_the_time_left_after_listing() {
    use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
    use wefton_execution_ports::clock::ClockPort;
    use wefton_models::models_sync_exec::{
        DiscoveryCapture, DiscoveryCaptureOutcome, DiscoveryCaptureRequest,
    };

    struct ListingClock(Duration);
    impl ClockPort for ListingClock {
        fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
            let elapsed = self.0;
            Box::new(move || elapsed)
        }
        fn now(&self) -> std::time::SystemTime {
            panic!("discovery must use elapsed time")
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(&self, _: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
            panic!("unexpected reconciliation")
        }
    }

    #[derive(Default)]
    struct Capture(std::sync::Mutex<Vec<u64>>);
    impl DiscoveryCapture for Capture {
        fn capture(
            &self,
            request: &DiscoveryCaptureRequest<'_>,
        ) -> Result<DiscoveryCaptureOutcome, WeftonError> {
            self.0.lock().unwrap().push(request.timeout_ms);
            Ok(DiscoveryCaptureOutcome::Exited {
                exit_code: Some(0),
                stdout: "muse-wonder-1.0".into(),
                stderr_tail: String::new(),
            })
        }
    }

    for (elapsed_ms, expected) in [
        (350, vec![1000, 650]),
        (1000, vec![1000]),
        (1100, vec![1000]),
    ] {
        let h = Harness::new();
        register(&h, "READY");
        let mut executor = h.executor(ChildEnvironment::new());
        let capture = Arc::new(Capture::default());
        executor.clock = Arc::new(ListingClock(Duration::from_millis(elapsed_ms)));
        executor.capture = capture.clone();
        sync_with_options(
            "human:tester",
            h.state.as_ref(),
            &h.registry,
            &executor,
            true,
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(*capture.0.lock().unwrap(), expected);
        assert_eq!(policy(&h).catalog[0].model, "muse-wonder-1.0");
    }
}

#[test]
fn admitted_cli_lists_models_and_efforts_for_spawn() {
    let h = Harness::new();
    h.write_script(r#"
echo "$*" >> calls
[ "$MUSE_NO_AUTO_UPDATE" = 1 ] || exit 1
[ -z "${META_API_KEY+x}" ] || exit 1
case "$*" in
  "exec --list-models") printf '%s\n' muse-wonder-1.0 muse-next-9.8 muse-next-9.8 ;;
  "exec --help") printf '%s\n' '  --reasoning-effort <EFFORT>' '    Reasoning effort: low|high|ultra' ;;
  "model-profile show muse-next-9.8 --effort low") exit 2 ;;
  "model-profile show "*) printf 'model:  %s\neffort: %s\n' "$3" "$5" ;;
  *) exit 2 ;;
esac"#);
    let executor = h.executor(ChildEnvironment::new());
    let run = || sync("human:tester", h.state.as_ref(), &h.registry, &executor);
    register(&h, "DISCOVERED");
    assert!(run().is_err());
    assert_no_row(&h);
    assert!(!h.root.join("calls").exists());

    register(&h, "READY");
    assert!(run().unwrap().applied);
    let catalog = policy(&h);
    for id in ["muse-wonder-1.0", "muse-next-9.8"] {
        assert!(
            validate_spawn_model(&catalog, "muse", Some(id), Some("ultra"))
                .unwrap()
                .is_some()
        );
        let row = catalog.catalog.iter().find(|row| row.model == id).unwrap();
        assert_eq!(row.cli_id.as_deref(), Some(id));
        if id == "muse-next-9.8" {
            assert_eq!(row.efforts, ["high", "ultra"]);
        } else {
            assert_eq!(row.efforts, ["low", "high", "ultra"]);
        }
        assert_eq!(
            row.discovery_source.as_deref(),
            Some("muse-exec-list-models")
        );
    }
    assert_eq!(catalog.catalog.len(), 2);
    assert_eq!(
        std::fs::read_to_string(h.root.join("calls")).unwrap(),
        concat!(
            "exec --list-models\nexec --help\n",
            "model-profile show muse-wonder-1.0 --effort low\n",
            "model-profile show muse-wonder-1.0 --effort high\n",
            "model-profile show muse-wonder-1.0 --effort ultra\n",
            "model-profile show muse-next-9.8 --effort low\n",
            "model-profile show muse-next-9.8 --effort high\n",
            "model-profile show muse-next-9.8 --effort ultra\n",
        )
    );
    assert!(validate_spawn_model(&catalog, "muse", Some("muse-missing"), None).is_err());
    assert_eq!(run().unwrap().counts.unchanged, 2);
}

#[test]
fn shipped_muse_default_is_a_fallback_when_listing_fails() {
    let h = Harness::new();
    register(&h, "READY");
    let executor = h.executor(ChildEnvironment::new());
    for script in ["exit 1", "exit 0", "echo 'Usage: muse exec [OPTIONS]'"] {
        h.write_script(script);
        let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
        assert!(result.applied);
        let catalog = policy(&h);
        assert_eq!(catalog.catalog.len(), 1);
        let row = &catalog.catalog[0];
        assert_eq!(row.cli, "muse");
        assert_eq!(row.cli_id.as_deref(), Some("muse-spark-1.3"));
        assert_eq!(row.efforts, ["low", "medium", "high"]);
        assert_eq!(
            row.discovery_source.as_deref(),
            Some("muse-default-fallback")
        );
    }
}

#[test]
fn fallback_does_not_overwrite_cli_discovered_muse_entry() {
    let h = Harness::new();
    register(&h, "READY");
    let executor = h.executor(ChildEnvironment::new());
    let run = || sync("human:tester", h.state.as_ref(), &h.registry, &executor);
    h.write_script(
        r#"
case "$*" in
  "exec --list-models") printf '%s\n' muse-spark-1.3 muse-wonder-1.0 ;;
  "exec --help") printf '%s\n' '  --reasoning-effort <EFFORT>' '    Reasoning effort: low|high|ultra' ;;
  "model-profile show "*) printf 'model:  %s\neffort: %s\n' "$3" "$5" ;;
  *) exit 2 ;;
esac"#,
    );
    assert!(run().unwrap().applied);
    h.write_script("exit 1");
    let result = run().unwrap();
    assert_eq!(result.counts.updated, 0);
    assert_eq!(result.counts.unchanged, 1);
    let receipt = h
        .state
        .store()
        .get("runtime-model-lists", "meta.muse")
        .unwrap()
        .unwrap();
    assert_eq!(receipt.version, 1, "fallback did not read a new list");
    let catalog = policy(&h);
    assert!(
        catalog
            .catalog
            .iter()
            .all(|row| row.available != Some(false))
    );
    let row = catalog
        .catalog
        .iter()
        .find(|row| row.model == "muse-spark-1.3")
        .unwrap();
    assert_eq!(row.efforts, ["low", "high", "ultra"]);
    assert_eq!(
        row.discovery_source.as_deref(),
        Some("muse-exec-list-models")
    );
    assert!(
        validate_spawn_model(&catalog, "muse", Some("muse-spark-1.3"), Some("ultra"))
            .unwrap()
            .is_some()
    );
}

#[test]
fn maintenance_previews_then_replaces_the_fallback_and_passes_spawn_preflight() {
    let h = Harness::new();
    seed_agents(&h);
    register(&h, "READY");
    std::fs::write(h.root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let cli = |args: &[&str]| {
        crate::harness::ext::wefton_command()
            .args(args)
            .args(["--actor", "human:tester", "--data-dir"])
            .arg(&h.root)
            .output()
            .unwrap()
    };
    let maintenance = |preview: bool| {
        let mut args = vec!["maintenance", "--only", "models", "--json"];
        if preview {
            args.push("--dry-run");
        }
        let out = cli(&args);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_str::<serde_json::Value>(
            std::str::from_utf8(&out.stdout)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap()
    };
    let spawn = || {
        let out = cli(&[
            "agent",
            "spawn",
            "--project",
            GOPS_PROJECT,
            "--name",
            "wonder",
            "--task-title",
            "catalog test",
            "--runtime",
            "meta.muse",
            "--model",
            "muse-wonder-1.0",
        ]);
        String::from_utf8(out.stderr).unwrap()
    };
    h.write_script("exit 1");
    assert_eq!(maintenance(false)["added"], 1);
    assert!(spawn().contains("current_policy_document_missing"));
    h.write_script(
        r#"
case "$*" in
  "exec --list-models") printf 'muse-spark-1.3\nmuse-wonder-1.0\n' ;;
  *) exit 1 ;;
esac"#,
    );
    let before = h.policy_row().unwrap().version;
    let preview = maintenance(true);
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["added"], 1);
    assert_eq!(preview["updated"], 1);
    assert_eq!(h.policy_row().unwrap().version, before);
    assert!(spawn().contains("current_policy_document_missing"));
    let applied = maintenance(false);
    assert_eq!(applied["catalog"][1]["cli_id"], "muse-wonder-1.0");
    let result = spawn();
    // This fixture lacks a project launch policy, so no launch can follow.
    assert!(
        result.contains("current_policy_document_missing"),
        "{result}"
    );
    assert!(!result.contains("model_not_in_catalog"), "{result}");
}

#[test]
fn muselevel_empty_home_keeps_profile_levels_without_inventing_a_list() {
    let h = Harness::new();
    register(&h, "READY");
    h.write_script(r#"
[ "$MUSE_NO_AUTO_UPDATE" = 1 ] || exit 1
case "$*" in
  "exec --list-models") echo 'missing meta credentials' >&2; exit 1 ;;
  "exec --help") printf '%s\n' '      --reasoning-effort <EFFORT>' '          Reasoning effort: none|minimal|low|medium|high|xhigh|max|ultra' ;;
  "model-profile show muse-spark-1.3 --effort ultra") echo 'unavailable on this plan' >&2; exit 2 ;;
  "model-profile show muse-spark-1.3 --effort max") printf 'model:  %s\neffort: high\n' "$3" ;;
  "model-profile show muse-ember-1.0 --effort high") exit 2 ;;
  "model-profile show "*) printf 'model:  %s\neffort: %s\n\ndefault_reasoning_effort   high\n' "$3" "$5" ;;
  *) exit 2 ;;
esac"#);
    let cli = |args: &[&str]| {
        let out = crate::harness::ext::wefton_command()
            .args(args)
            .arg("--data-dir")
            .arg(&h.root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // Maintenance recorded the previous installation before the upgrade.
    let mut prior = wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
        .unwrap()
        .remove(0);
    prior.plugin_version = "1.4.28".into();
    wefton_models::models_sync_exec::runtime_models_due(h.state.store(), &prior).unwrap();
    for attempt in 0..2 {
        if attempt == 1 {
            h.write_script("exit 1");
        }
        cli(&[
            "maintenance",
            "--only",
            "models",
            "--json",
            "--actor",
            "human:tester",
        ]);
        let shown = cli(&["models", "list", "--runtime", "meta.muse"]);
        assert!(
            shown.contains("[none, minimal, low, medium, high, xhigh]"),
            "{shown}"
        );
        let catalog = policy(&h);
        assert_eq!(catalog.catalog.len(), 6);
        let ember = catalog
            .catalog
            .iter()
            .find(|row| row.model == "muse-ember-1.0")
            .unwrap();
        assert!(ember.efforts.iter().any(|level| level == "low"));
        assert!(!ember.efforts.iter().any(|level| level == "high"));
        let row = &catalog.catalog[0];
        assert_eq!(row.model, "muse-spark-1.3");
        assert_eq!(
            row.efforts,
            ["none", "minimal", "low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            row.discovery_source.as_deref(),
            Some("muse-default-fallback")
        );
        assert!(
            h.state
                .store()
                .get("runtime-model-lists", "meta.muse")
                .unwrap()
                .is_none()
        );
        assert!(validate_spawn_model(&catalog, "muse", Some(&row.model), Some("low")).is_ok());
        let error =
            validate_spawn_model(&catalog, "muse", Some(&row.model), Some("ultra")).unwrap_err();
        assert!(
            error
                .message
                .ends_with("valid efforts: none, minimal, low, medium, high, xhigh"),
            "{error:?}"
        );
    }
}

#[test]
fn muselevel_interrupted_profiles_publish_no_partial_series() {
    use wefton_models::models_sync_exec::{
        DiscoveryCapture, DiscoveryCaptureOutcome, DiscoveryCaptureRequest,
    };

    struct Interrupted;
    impl DiscoveryCapture for Interrupted {
        fn capture(
            &self,
            request: &DiscoveryCaptureRequest<'_>,
        ) -> Result<DiscoveryCaptureOutcome, WeftonError> {
            let stdout = match request.argv.join(" ").as_str() {
                "exec --list-models" => "muse-wonder-1.0",
                "exec --help" => "  --reasoning-effort <EFFORT>  low|high",
                "model-profile show muse-wonder-1.0 --effort low" => {
                    "model:  muse-wonder-1.0\neffort: low"
                }
                "model-profile show muse-wonder-1.0 --effort high" => {
                    return Ok(DiscoveryCaptureOutcome::TimedOut);
                }
                other => panic!("{other}"),
            };
            Ok(DiscoveryCaptureOutcome::Exited {
                exit_code: Some(0),
                stdout: stdout.into(),
                stderr_tail: String::new(),
            })
        }
    }
    let h = Harness::new();
    register(&h, "READY");
    let mut executor = h.executor(ChildEnvironment::new());
    executor.capture = Arc::new(Interrupted);
    let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor);
    assert_eq!(reason_of(&result.err().unwrap()), Some("exec_timeout"));
    assert_no_row(&h);
}
