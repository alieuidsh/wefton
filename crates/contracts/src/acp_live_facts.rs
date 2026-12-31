//! ONE builder of the ACP facts in force.
//!
//! "The ACP facts of this runtime and model on this host now": the
//! manifest's own list (the embedded profiles for shipped runtimes,
//! the admitted manifest for community ones), with the levels the last
//! probe stored REPLACING it, and a runtime that applies no effort
//! offering none whatever a stored list says. Every caller of the one
//! start function ([`answer`](crate::launch_answer::answer),
//! [`answer_dated`](crate::launch_answer::answer_dated)) and of its
//! shared core
//! ([`check_manifest_choice`](crate::launch_answer::check_manifest_choice))
//! takes its facts from [`acp_input_for`]; the launch-side checks take
//! their levels from [`offered_with_live`]. One builder, one combining
//! rule, so spawn, dispatch, ask, set-model, the models list, the turn
//! preflight and the launch cannot differ.

use crate::acp_manifest_facts;
use crate::launch_answer::{AcpFacts, AcpInput, CatalogRow};

/// What a no-levels refusal says when a probe may still list levels: it
/// names the version and the exact command that reads the list, in both
/// languages. Shared by the prediction and the launch, so both refuse
/// with the same sentence.
pub fn no_effort_sentence(runtime: &str) -> String {
    format!(
        "This version of {runtime} has no read effort list yet; run `wefton maintenance --only models --actor human:<name>` to read its levels / 此版本的 {runtime} 尚未讀取強度清單；請執行 `wefton maintenance --only models --actor human:<名稱>` 讀取其強度"
    )
}

/// Compose a Grok model id with its thinking level as part of the name
/// (`grok-4.7` + `medium` -> `grok-4.7-medium`).
pub fn compose_model_setting_id(base: &str, effort: &str) -> String {
    let base = base.trim();
    let effort = effort.trim();
    if effort.is_empty() {
        return base.to_owned();
    }
    if let Some((existing_base, _)) = base.split_once("[reasoning_effort=") {
        return format!("{existing_base}-{effort}");
    }
    if let Some(suffix) = base.rsplit('-').next()
        && suffix == effort
    {
        return base.to_owned();
    }
    format!("{base}-{effort}")
}

/// Split a combined Grok model name (`grok-4.7-medium` or
/// `grok-4.7[reasoning_effort=medium]`) into `(base_model, effort)`.
/// Returns `None` for other runtimes or for names that are exact catalog models.
pub fn split_model_setting_choice(
    runtime: &str,
    model: &str,
    catalog_models: &[&str],
) -> Option<(String, String)> {
    let canon = crate::runtime_list::aliases::canonical_runtime_id(runtime);
    let suffixes = crate::runtime_start::record(&canon)?["model_setting_suffixes"].as_array()?;
    let model = model.trim();
    if let Some((base, rest)) = model.split_once("[reasoning_effort=") {
        let level = rest.strip_suffix(']')?.trim();
        let base = base.trim();
        if !base.is_empty() && !level.is_empty() {
            return Some((base.to_owned(), level.to_owned()));
        }
        return None;
    }
    if catalog_models.contains(&model) {
        return None;
    }
    // Longest matching base model from the catalog wins (`grok-4.7-medium` -> `grok-4.7`, `medium`).
    let mut best: Option<(&str, &str)> = None;
    for candidate in catalog_models {
        if let Some(rest) = model.strip_prefix(candidate)
            && let Some(level) = rest.strip_prefix('-')
            && !level.is_empty()
            && !level.contains('-')
            && best.is_none_or(|(prev, _)| candidate.len() > prev.len())
        {
            best = Some((candidate, level));
        }
    }
    if let Some((base, level)) = best {
        return Some((base.to_owned(), level.to_owned()));
    }
    // Fallback when no catalog list is present yet: split only known effort suffixes.
    if catalog_models.is_empty()
        && let Some((base, level)) = model.rsplit_once('-')
        && !base.is_empty()
        && suffixes.iter().any(|suffix| suffix.as_str() == Some(level))
    {
        return Some((base.to_owned(), level.to_owned()));
    }
    None
}

/// The levels in force: a non-empty live list (the stored probe, the
/// session answer) REPLACES the profile's names; the profile counts
/// only while there is no list. A runtime that applies no effort
/// offers none, whatever a stored list says.
pub fn offered_with_live(apply_none: bool, profile: &[String], live: &[String]) -> Vec<String> {
    if apply_none {
        Vec::new()
    } else if live.is_empty() {
        profile.to_vec()
    } else {
        live.to_vec()
    }
}

/// A manifest's choice-relevant shape, from any manifest read: the
/// embedded profiles, a verified `AcpManifest`, or a community file.
/// The combining rule ([`LiveManifest::with_live`]) lives only here.
#[derive(Debug, Clone)]
pub struct LiveManifest {
    /// `effort.apply.kind == "none"`: no level is ever offered.
    pub apply_none: bool,
    /// The apply kind takes levels a probe may list
    /// (`set_config_option`, `model_setting`).
    pub probe_lists_levels: bool,
    /// The manifest's own levels.
    pub levels: Vec<String>,
    /// Model ids a `static` manifest lists; `None` when any non-blank
    /// id (or none) is accepted.
    pub static_models: Option<Vec<String>>,
    /// The manifest takes no model at all (`models.kind == "none"`).
    pub models_none: bool,
    /// The launch template needs `{model}` even when no model is named.
    pub model_required: bool,
    /// The launch needs a named effort (`restart_arg`).
    pub effort_required: bool,
}

impl LiveManifest {
    /// A shipped runtime's embedded manifest shape; `None` when no
    /// embedded manifest names this id.
    pub fn embedded(runtime: &str) -> Option<LiveManifest> {
        let kind = acp_manifest_facts::acp_effort_apply_kind(runtime)?;
        let apply_none = kind == "none";
        Some(LiveManifest {
            apply_none,
            probe_lists_levels: matches!(kind.as_str(), "set_config_option" | "model_setting"),
            levels: acp_manifest_facts::embedded_efforts(runtime).unwrap_or_default(),
            static_models: acp_manifest_facts::acp_static_models(runtime),
            models_none: acp_manifest_facts::acp_models_none(runtime),
            model_required: acp_manifest_facts::acp_model_required(runtime),
            effort_required: acp_manifest_facts::acp_effort_required(runtime),
        })
    }

    /// A community manifest's shape from its JSON document, in either
    /// the submitted shape (`discover` carries `kind`/`ids`) or the
    /// published one (`discover` names the kind, `ids` sits beside it).
    /// `None` when the document has no usable effort section.
    pub fn from_manifest_json(doc: &serde_json::Value) -> Option<LiveManifest> {
        let kind = doc
            .get("effort")?
            .get("apply")?
            .get("kind")?
            .as_str()?
            .to_owned();
        let levels: Vec<String> = doc
            .get("effort")?
            .get("levels")?
            .as_array()?
            .iter()
            .filter_map(|level| level.as_str().map(str::to_owned))
            .collect();
        let models = doc.get("models");
        let discover = models.and_then(|models| models.get("discover"));
        let discover_kind = discover
            .and_then(|discover| discover.as_str())
            .or_else(|| {
                discover
                    .and_then(|discover| discover.get("kind"))
                    .and_then(|kind| kind.as_str())
            })
            .unwrap_or("session");
        let static_models = (discover_kind == "static").then(|| {
            let mut ids: Vec<String> = models
                .and_then(|models| models.get("ids"))
                .and_then(|ids| ids.as_array())
                .map(|ids| {
                    ids.iter()
                        .filter_map(|id| id.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                ids = discover
                    .and_then(|discover| discover.get("ids"))
                    .and_then(|ids| ids.as_array())
                    .map(|ids| {
                        ids.iter()
                            .filter_map(|id| id.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
            }
            ids
        });
        let has =
            |value: &serde_json::Value| value.as_str().is_some_and(|text| text.contains("{model}"));
        let model_required = doc
            .get("launch")
            .and_then(|launch| launch.get("args"))
            .and_then(|args| args.as_array())
            .is_some_and(|args| args.iter().any(has))
            || doc
                .get("launch")
                .and_then(|launch| launch.get("env"))
                .and_then(|env| env.as_object())
                .is_some_and(|env| env.values().any(has))
            || doc
                .get("login")
                .and_then(|login| login.get("linux_env"))
                .and_then(|env| env.as_object())
                .is_some_and(|env| env.values().any(has));
        let apply_none = kind == "none";
        Some(LiveManifest {
            apply_none,
            probe_lists_levels: matches!(kind.as_str(), "set_config_option" | "model_setting"),
            levels,
            static_models,
            models_none: models
                .and_then(|models| models.get("kind"))
                .and_then(|kind| kind.as_str())
                == Some("none"),
            model_required,
            effort_required: kind == "restart_arg",
        })
    }

    /// The facts in force: this manifest with a stored live list.
    pub fn with_live(&self, live: &[String]) -> AcpFacts {
        AcpFacts {
            offered_efforts: offered_with_live(self.apply_none, &self.levels, live),
            static_models: self.static_models.clone(),
            models_none: self.models_none,
            model_required: self.model_required,
            effort_required: self.effort_required,
            probe_lists_levels: self.probe_lists_levels && !self.apply_none,
        }
    }
}

/// The stored levels in force for a runtime and model: the catalog row
/// the probe wrote, matched as the core matches it — the catalog
/// label, the program id, or the normalized spelling. Without a model
/// the first row speaks: the session's current model. No rows, no
/// match, or an ambiguous spelling means no list: the manifest rules.
pub fn stored_live_efforts(rows: &[CatalogRow], runtime: &str, model: Option<&str>) -> Vec<String> {
    let short = runtime.rsplit('.').next().unwrap_or(runtime);
    let in_space = || {
        rows.iter()
            .filter(|row| row.namespace == runtime || row.namespace == short)
    };
    let Some(wanted) = model else {
        return in_space()
            .next()
            .map(|row| row.efforts.clone())
            .unwrap_or_default();
    };
    if let Some(row) =
        in_space().find(|row| row.model == wanted || row.cli_id.as_deref() == Some(wanted))
    {
        return row.efforts.clone();
    }
    let key = crate::launch_answer::normalize_choice(wanted);
    if key.is_empty() {
        return Vec::new();
    }
    let mut fuzzy = in_space().filter(|row| {
        crate::launch_answer::normalize_choice(&row.model) == key
            || row
                .cli_id
                .as_deref()
                .is_some_and(|id| crate::launch_answer::normalize_choice(id) == key)
    });
    match (fuzzy.next(), fuzzy.next()) {
        (Some(one), None) => one.efforts.clone(),
        _ => Vec::new(),
    }
}

/// The one answer to "the ACP facts of this runtime and model on this
/// host now". `community` is the admitted community manifest's shape
/// (`None` when unreadable or absent); shipped runtimes resolve from
/// their embedded manifest. `rows` are the catalog rows the probe
/// wrote (unfiltered; the builder picks its namespace and model).
pub fn acp_input_for(
    os: &str,
    runtime: &str,
    community: Option<&LiveManifest>,
    rows: &[CatalogRow],
    model: Option<&str>,
) -> AcpInput {
    if !acp_manifest_facts::uses_generic_acp_on(os, runtime) {
        return AcpInput::NotAcp;
    }
    // A seat may hold the name with its level (`grok-4.7-medium`): the list
    // belongs to the model without the level.
    let short = runtime.rsplit('.').next().unwrap_or(runtime);
    let names: Vec<&str> = rows
        .iter()
        .filter(|row| row.namespace == runtime || row.namespace == short)
        .map(|row| row.model.as_str())
        .collect();
    let split = model.and_then(|name| split_model_setting_choice(runtime, name, &names));
    let base = split.as_ref().map(|(base, _)| base.as_str()).or(model);
    let live = stored_live_efforts(rows, runtime, base);
    if runtime.starts_with("unverified.") {
        let Some(manifest) = community else {
            return AcpInput::UnknownManifest;
        };
        return AcpInput::Facts(manifest.with_live(&live));
    }
    match LiveManifest::embedded(runtime) {
        Some(manifest) => AcpInput::Facts(manifest.with_live(&live)),
        // No embedded manifest names this id: no level is offered, as
        // the old embedded fallback did (empty list, unprobeable).
        None => AcpInput::Facts(AcpFacts::default()),
    }
}

#[cfg(test)]
mod grok_model_setting_tests {
    use super::{compose_model_setting_id, no_effort_sentence, split_model_setting_choice};

    #[test]
    fn a_name_with_its_level_has_the_levels_of_its_model() {
        use crate::launch_answer::{AcpInput, CatalogRow};
        let rows = [CatalogRow {
            model: "grok-4.7".into(),
            cli_id: None,
            efforts: vec!["low".into(), "medium".into()],
            namespace: "xai.grok".into(),
        }];
        for name in ["grok-4.7", "grok-4.7-medium"] {
            let facts = super::acp_input_for("linux", "xai.grok", None, &rows, Some(name));
            let AcpInput::Facts(facts) = facts else {
                panic!("{name}: no facts");
            };
            assert_eq!(facts.offered_efforts, ["low", "medium"], "{name}");
        }
    }

    #[test]
    fn grok_model_setting_split_compose_and_refusal() {
        assert_eq!(
            compose_model_setting_id("grok-4.7", "medium"),
            "grok-4.7-medium"
        );
        assert_eq!(
            compose_model_setting_id("grok-4.7-medium", "medium"),
            "grok-4.7-medium"
        );
        assert_eq!(
            compose_model_setting_id("grok-4.7[reasoning_effort=low]", "high"),
            "grok-4.7-high"
        );
        let catalog = ["grok-4.7", "grok-4.6", "composer-2.5"];
        assert_eq!(
            split_model_setting_choice("xai.grok", "grok-4.7-medium", &catalog),
            Some(("grok-4.7".into(), "medium".into()))
        );
        assert_eq!(
            split_model_setting_choice("xai.grok", "grok-4.7[reasoning_effort=high]", &catalog),
            Some(("grok-4.7".into(), "high".into()))
        );
        assert_eq!(
            split_model_setting_choice("xai.grok", "grok-4.7", &catalog),
            None
        );
        assert_eq!(
            split_model_setting_choice("openai.codex", "grok-4.7-medium", &catalog),
            None
        );
        assert_eq!(
            split_model_setting_choice("xai.grok", "grok-4.7-medium", &[]),
            Some(("grok-4.7".into(), "medium".into()))
        );
        let msg = no_effort_sentence("xai.grok");
        assert!(
            msg.contains("wefton maintenance --only models --actor human:<name>"),
            "{msg}"
        );
        assert!(
            !msg.contains("offers no effort levels over this connection"),
            "{msg}"
        );
    }
}
