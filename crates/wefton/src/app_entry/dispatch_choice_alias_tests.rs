use super::*;
use wefton_feature_ports::models::SpawnCatalogEntry;

#[test]
fn a_runtime_alias_chooses_the_ready_canonical_runtime() {
    let inputs = ChoiceInputs {
        policy: SpawnModelPolicy {
            // One function: the alias test catalogs what the agy
            // one-shot serves, so aliasing stays the test's subject.
            catalog: vec![SpawnCatalogEntry {
                model: "antigravity-default".into(),
                runtime: "google.agy".into(),
                cli_id: None,
                efforts: vec!["high".into()],
                tier: None,
            }],
            assignments: BTreeMap::new(),
        },
        ready: vec!["google.agy".into()],
        admissions: Default::default(),
    };
    for typed in ["agy", "community.agy", "google.agy"] {
        let explicit = Explicit {
            runtime: Some(typed),
            ..Explicit::default()
        };
        let choice = choose(&inputs, "worker", explicit, None, Language::En);
        if cfg!(windows) {
            let error = choice.expect_err("AGY is unavailable on Windows");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_launch_unsupported".into())),
                "{typed}"
            );
            continue;
        }
        let choice = choice.unwrap_or_else(|error| panic!("{typed}: {error:?}"));
        assert_eq!(choice.runtime, "google.agy", "{typed}");
        assert_eq!(choice.model, None, "{typed}");
    }
}
