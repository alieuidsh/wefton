use super::*;
use wefton_agents::agent_lifecycle::validate_spawn_model;
use wefton_model_rules::model_policy::{ModelPolicy, decode_model_policy};

fn register(h: &Harness, state: &str) {
    register_version(h, state, "1.6.7");
}

fn register_version(h: &Harness, state: &str, version: &str) {
    let shipped: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../assets/runtimes/registry.json")).unwrap();
    let agy = shipped["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["metadata"]["id"] == "google.agy")
        .unwrap();
    let registry = serde_json::json!({"version": 1, "runtimes": [{
        "id": "google.agy", "plugin_version": version, "digest": "a".repeat(64), "state": state, "path": h.script, "spec": agy["spec"]
    }]});
    std::fs::write(h.root.join("runtimes/registry.json"), registry.to_string()).unwrap();
}

fn policy(h: &Harness) -> ModelPolicy {
    decode_model_policy(&JsonValue::Object(h.policy_row().unwrap().fields)).unwrap()
}

fn row<'a>(
    catalog: &'a ModelPolicy,
    model: &str,
) -> &'a wefton_model_rules::model_policy::CatalogEntry {
    catalog
        .catalog
        .iter()
        .find(|row| row.model == model)
        .unwrap_or_else(|| panic!("row {model}: {:?}", catalog.catalog))
}

// The stand-in answers exactly the two read-only probes the sync may
// run (`models`, `--help`); anything else fails the sync loudly.
const MODELS_CASE: &str = r#""models") printf 'Fetching available models...\ngemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-xhigh\tGemini Neon (XHigh)\ngemini-4-neon-medium\tGemini Neon (Medium)\ngemini-4-neon-low\tGemini Neon (Low)\ngemini-4-carbon-medium\tGemini Carbon (Medium)\ngemini-4-carbon-high\tGemini Carbon (High)\ngemini-4-carbon-low\tGemini Carbon (Low)\ngemini-helium-high\tGemini Helium (High)\ngemini-helium-xhigh\tGemini Helium (XHigh)\ngemini-helium-medium\tGemini Helium (Medium)\ngemini-helium-low\tGemini Helium (Low)\ngemini-4-hydrogen-high\tGemini Hydrogen (High)\ngemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)\ngemini-4-hydrogen-medium\tGemini Hydrogen (Medium)\ngemini-4-hydrogen-low\tGemini Hydrogen (Low)\ngemini-pro-orchestrator-neon\tOrchestrator (Neon)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\nclaude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\nclaude-opus-5-5-high\tClaude Opus 5.5 (High)\nclaude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)\nclaude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\nclaude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)\n' ;;"#;

const HELP_CASE: &str = r#""--help") printf '%s\n' 'Usage: antigravity [OPTIONS] [COMMAND]' '  --effort <none|low|medium|high|xhigh|max>  Reasoning effort for the current CLI session' ;;"#;

fn listing_script() -> String {
    format!(
        "echo \"$*\" >> calls\ncase \"$*\" in\n  {MODELS_CASE}\n  {HELP_CASE}\n  *) exit 2 ;;\nesac"
    )
}

#[test]
fn admitted_cli_lists_models_and_efforts_for_spawn() {
    let h = Harness::new();
    h.write_script(&listing_script());
    let executor = h.executor(ChildEnvironment::new());
    let run = || sync("human:tester", h.state.as_ref(), &h.registry, &executor);
    register(&h, "DISCOVERED");
    assert!(run().is_err());
    assert_no_row(&h);
    assert!(!h.root.join("calls").exists());

    register(&h, "READY");
    assert!(run().unwrap().applied);
    let catalog = policy(&h);
    // Effort variants fold into their base with the program id kept.
    let neon = row(&catalog, "gemini neon");
    assert_eq!(neon.cli_id.as_deref(), Some("gemini-4-neon"));
    // Levels keep the program's own order, as the list writes them.
    assert_eq!(neon.efforts, ["high", "xhigh", "medium", "low"]);
    assert_eq!(neon.discovery_source.as_deref(), Some("agy-models-list"));
    // The level a newer program version added parses like the older ones.
    assert!(
        validate_spawn_model(&catalog, "agy", Some("gemini neon"), Some("xhigh"))
            .unwrap()
            .is_some()
    );
    // Models the list restricts keep their own variants.
    let sonnet = row(&catalog, "claude sonnet 5.5");
    assert_eq!(sonnet.cli_id.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(sonnet.efforts, ["low", "medium", "high"]);
    // Rows without a level variant carry the session levels from help.
    let orchestrator = row(&catalog, "orchestrator (neon)");
    assert_eq!(
        orchestrator.cli_id.as_deref(),
        Some("gemini-pro-orchestrator-neon")
    );
    assert_eq!(
        orchestrator.efforts,
        ["none", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(catalog.catalog.len(), 8);
    // Only the two read-only probes ran, in order.
    assert_eq!(
        std::fs::read_to_string(h.root.join("calls")).unwrap(),
        "models\n--help\n"
    );
    assert!(validate_spawn_model(&catalog, "agy", Some("gemini nosuch"), None).is_err());
    assert!(validate_spawn_model(&catalog, "agy", Some("gemini neon"), Some("turbo")).is_err());
    assert_eq!(run().unwrap().counts.unchanged, 8);
}

#[test]
fn shipped_agy_default_is_a_fallback_when_listing_fails() {
    let h = Harness::new();
    register(&h, "READY");
    let executor = h.executor(ChildEnvironment::new());
    for script in ["exit 1", "exit 0", "echo 'Usage: antigravity [OPTIONS]'"] {
        h.write_script(script);
        let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
        assert!(result.applied);
        let catalog = policy(&h);
        assert_eq!(catalog.catalog.len(), 1);
        let row = &catalog.catalog[0];
        assert_eq!(row.cli, "agy");
        assert_eq!(row.cli_id.as_deref(), Some("antigravity-default"));
        assert_eq!(row.efforts, ["high"]);
        assert_eq!(
            row.discovery_source.as_deref(),
            Some("agy-default-fallback")
        );
    }
}

#[test]
fn fallback_does_not_overwrite_cli_discovered_agy_entry() {
    let h = Harness::new();
    register(&h, "READY");
    let executor = h.executor(ChildEnvironment::new());
    let run = || sync("human:tester", h.state.as_ref(), &h.registry, &executor);
    h.write_script(&listing_script());
    assert!(run().unwrap().applied);
    assert_eq!(policy(&h).catalog.len(), 8);
    h.write_script("exit 1");
    let result = run().unwrap();
    assert!(result.applied);
    // The discovered rows survive; the fallback adds no phantom row
    // next to them.
    assert_eq!(policy(&h).catalog.len(), 8);
    assert_eq!(result.counts.added, 0);
    assert!(
        policy(&h)
            .catalog
            .iter()
            .all(|row| row.model != "antigravity-default")
    );
}

#[test]
fn model_sync_keeps_full_names_when_help_lists_no_levels() {
    let h = Harness::new();
    register(&h, "READY");
    h.write_script("case \"$*\" in models) printf 'x-high\\tX (High)\\nx-max\\tX (Max)\\n';; --help) exit 1;; *) exit 2;; esac");
    let executor = h.executor(ChildEnvironment::new());
    assert!(
        sync("human:tester", h.state.as_ref(), &h.registry, &executor)
            .unwrap()
            .applied
    );
    let catalog = policy(&h);
    let ids: Vec<_> = catalog
        .catalog
        .iter()
        .filter_map(|row| row.cli_id.as_deref())
        .collect();
    assert!(ids.contains(&"x-high") && ids.contains(&"x-max"), "{ids:?}");
}

#[test]
fn agy_stderr_help_supplies_session_levels_without_a_signed_in_list() {
    let h = Harness::new();
    register(&h, "READY");
    h.write_script(r#"
case "$*" in
  models) echo 'Error: Please sign in to view available models.' >&2; exit 1 ;;
  --help) printf '%s\n' 'Usage of antigravity:' '  --effort                        Reasoning effort for the current CLI session (none|low|medium|high|xhigh|max)' >&2 ;;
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
    cli(&[
        "maintenance",
        "--only",
        "models",
        "--actor",
        "human:tester",
        "--json",
    ]);
    let shown = cli(&["models", "list", "--runtime", "google.agy"]);
    assert!(
        shown.contains("[none, low, medium, high, xhigh, max]"),
        "{shown}"
    );
    assert!(shown.contains("gemini helium (low)"), "{shown}");
    assert!(
        shown.contains("sign-in") && !shown.contains("wefton maintenance"),
        "{shown}"
    );
    let catalog = policy(&h);
    assert_eq!(catalog.catalog.len(), 1);
    let fallback = row(&catalog, "antigravity-default");
    assert_eq!(
        fallback.discovery_source.as_deref(),
        Some("agy-default-fallback")
    );
    assert!(validate_spawn_model(&catalog, "agy", Some(&fallback.model), Some("low")).is_ok());
    assert!(
        h.state
            .store()
            .get("runtime-model-lists", "google.agy")
            .unwrap()
            .is_none()
    );
}

#[test]
fn agy_stderr_help_respects_exit_status_and_listed_variants() {
    for status in [1, 0] {
        let h = Harness::new();
        register(&h, "READY");
        let executor = h.executor(ChildEnvironment::new());
        h.write_script(&format!(
            r#"
case "$*" in
  {MODELS_CASE}
  --help) echo '  --effort   Reasoning effort (low|high|max)' >&2; exit {status} ;;
  *) exit 2 ;;
esac"#
        ));
        sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
        let catalog = policy(&h);
        let levels = &row(&catalog, "orchestrator (neon)").efforts;
        if status == 0 {
            assert_eq!(
                row(&catalog, "claude sonnet 5.5").efforts,
                ["low", "medium", "high"]
            );
            assert_eq!(levels, &["low", "high", "max"]);
        } else {
            assert!(levels.is_empty());
        }
    }
}

#[test]
fn agy_sign_in_only_list_keeps_names_and_wire_ids_across_upgrade() {
    use wefton_contracts::{launch_answer::CatalogRow, wire_model::WireModelId};
    let h = Harness::new();
    let executor = h.executor(ChildEnvironment::new());
    let run = || sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    let view = || {
        let inventory =
            wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem()).unwrap();
        wefton_models::models_catalog::catalog_view(policy(&h).catalog, &inventory, h.state.store())
    };
    let denied = "echo 'Error: Please sign in to view available models' >&2; exit 1";
    register(&h, "READY");
    h.write_script(denied);
    run();
    let declared = view().current;
    assert_eq!(declared.len(), 24);
    let rows: Vec<_> = declared
        .iter()
        .map(|r| CatalogRow {
            namespace: r.cli.clone(),
            model: r.model.clone(),
            cli_id: r.cli_id.clone(),
            efforts: r.efforts.clone(),
        })
        .collect();
    register_version(&h, "READY", "1.5.30");
    h.write_script(&format!("case \"$*\" in {MODELS_CASE} *) exit 1 ;; esac"));
    run();
    let read = view().current;
    let offered: Vec<_> = read.iter().filter(|r| r.available != Some(false)).collect();
    assert_eq!(offered.len(), 23);
    for entry in offered {
        let id = WireModelId::resolve("google.agy", &rows, Some(&entry.model));
        let argv = wefton_transports::antigravity::argv_for(id.as_ref(), None);
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "--model" && Some(&pair[1]) == entry.cli_id.as_ref()),
            "{entry:?} {argv:?}"
        );
    }
    register(&h, "READY");
    h.write_script(denied);
    run();
    let out = crate::harness::ext::wefton_command()
        .env_clear()
        .env("HOME", &h.root)
        .env("WEFTON_RUNTIME_LIST_URL", "offline:fixture")
        .args([
            "models",
            "list",
            "--runtime",
            "google.agy",
            "--json",
            "--data-dir",
        ])
        .arg(&h.root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let listed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let models = listed["models"].as_array().unwrap();
    assert_eq!(models.len(), 24, "{listed}");
    assert!(models.iter().all(|r| r["available"] == true), "{listed}");
    assert_eq!(
        models
            .iter()
            .filter(|r| r["readWithVersion"] == "1.5.30")
            .count(),
        23
    );
    assert!(listed["note"].as_str().unwrap().contains("sign-in"));
    h.write_script("printf 'only-id\\tOnly Model\\n'");
    run();
    let current = view().current;
    let offered: Vec<_> = current
        .iter()
        .filter(|r| r.available != Some(false))
        .collect();
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].cli_id.as_deref(), Some("only-id"));
}
