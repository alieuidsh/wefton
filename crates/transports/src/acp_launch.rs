//! Expand each public launch value once. Never interpret a substituted value
//! as a second template or include it in a diagnostic.
use super::*;

pub const LOGIN_DIR: &str = "/auth";
pub const STATE_DIR: &str = "/var/lib/wefton-state";
const UNRESOLVED: &str = "acp_manifest_placeholder_unresolved";

#[derive(Default, Clone, Copy)]
pub struct LaunchValues<'a> {
    pub effort: Option<&'a str>,
    pub model: Option<&'a str>,
}

#[derive(Debug)]
pub struct ResolvedLaunch {
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub extra_write_roots: Vec<String>,
}

fn expand(
    value: &str,
    field: &str,
    values: &LaunchValues<'_>,
    login: bool,
) -> Result<String, ManifestError> {
    let mut out = String::new();
    let mut rest = value;
    while let Some((prefix, tail)) = rest.split_once('{') {
        out.push_str(prefix);
        let (key, next) = tail.split_once('}').ok_or_else(|| err(UNRESOLVED, field))?;
        let replacement = match key {
            "login_dir" if login => Some(LOGIN_DIR),
            "state_dir" => Some(STATE_DIR),
            "effort" => values.effort,
            "model" => values.model,
            _ => None,
        }
        .ok_or_else(|| err(UNRESOLVED, field))?;
        out.push_str(replacement);
        rest = next;
    }
    out.push_str(rest);
    if out.contains(['{', '}']) {
        return Err(err(UNRESOLVED, field));
    }
    Ok(out)
}

fn resolve(m: &AcpManifest, values: &LaunchValues<'_>) -> Result<ResolvedLaunch, ManifestError> {
    let login = m.login.linux_dir.is_some() || m.tier == Tier::Verified;
    // A standalone placeholder is the preceding option's value.
    // A placeholder embedded in an argument affects only that argument.
    let missing = |value: &str| {
        values.model.is_none() && value.contains("{model}")
            || values.effort.is_none() && value.contains("{effort}")
    };
    let mut keep = vec![true; m.launch.args.len()];
    for index in 0..m.launch.args.len() {
        if !missing(&m.launch.args[index]) {
            continue;
        }
        keep[index] = false;
        if matches!(m.launch.args[index].as_str(), "{model}" | "{effort}")
            && index > 0
            && keep[index - 1]
        {
            let flag = &m.launch.args[index - 1];
            if flag.starts_with('-') && !flag.contains('=') && !flag.contains(['{', '}']) {
                keep[index - 1] = false;
            }
        }
    }
    let args = m
        .launch
        .args
        .iter()
        .enumerate()
        .filter(|(index, _)| keep[*index])
        .map(|(i, v)| expand(v, &format!("launch.args[{i}]"), values, login))
        .collect::<Result<_, _>>()?;
    let mut env = BTreeMap::new();
    for (field, map) in [
        ("launch.env", &m.launch.env),
        ("login.linux.env", &m.login.linux_env),
    ] {
        for (key, v) in map {
            if values.model.is_none() && v.contains("{model}")
                || values.effort.is_none() && v.contains("{effort}")
            {
                continue;
            }
            env.insert(
                key.clone(),
                expand(v, &format!("{field}.{key}"), values, login)?,
            );
        }
    }
    let extra_write_roots = m
        .isolation
        .extra_write
        .iter()
        .map(|v| expand(v, "isolation.extra_write", &LaunchValues::default(), false))
        .collect::<Result<_, _>>()?;
    Ok(ResolvedLaunch {
        args,
        env,
        extra_write_roots,
    })
}

pub(super) fn validate_templates(m: &AcpManifest) -> Result<(), ManifestError> {
    let restart = m.effort.apply.kind == "restart_arg";
    let has_arg = m.launch.args.iter().any(|v| v.contains("{effort}"));
    let mut templates = m
        .launch
        .args
        .iter()
        .chain(m.launch.env.values())
        .chain(m.login.linux_env.values());
    if restart != has_arg
        || (restart && m.effort.levels.is_empty())
        || (!restart && templates.clone().any(|v| v.contains("{effort}")))
    {
        return Err(err("bad_effort", "effort.apply"));
    }
    if m.models.kind == "none" && templates.any(|v| v.contains("{model}")) {
        return Err(err("bad_models", "models.kind"));
    }
    if m.tier == Tier::Community {
        resolve(
            m,
            &LaunchValues {
                effort: Some("tier"),
                model: Some("model"),
            },
        )?;
    }
    Ok(())
}

pub fn launch_for(
    m: &AcpManifest,
    values: &LaunchValues<'_>,
) -> Result<ResolvedLaunch, ManifestError> {
    launch_for_live(m, values, &[])
}

/// `launch_for` with the live list in force: a level the session
/// answered maps through the profile mapping when it has one, else
/// passes through unchanged.
/// Sandbox catalog argv: base launch args plus profile `sandboxed_args`.
pub fn sandbox_launch_argv(m: &AcpManifest, launch: &ResolvedLaunch) -> Vec<String> {
    let Some(extra) = &m.launch.sandboxed_args else {
        return launch.args.clone();
    };
    let mut argv = launch.args.clone();
    let at = extra.insert_at.min(argv.len());
    argv.splice(at..at, extra.args.iter().cloned());
    argv
}

pub fn launch_for_live(
    m: &AcpManifest,
    values: &LaunchValues<'_>,
    live: &[String],
) -> Result<ResolvedLaunch, ManifestError> {
    let mut mapped = *values;
    // A written model reaches the program's own command spelled as
    // listed: `M-A` launches as `m-a`. Only a unique spelling match
    // renames; anything else stays as written for the check to judge.
    if m.models.discover == "static"
        && let Some(model) = values.model
    {
        let canonical =
            wefton_contracts::launch_answer::canonical_choice_model(&m.models.ids, model);
        if canonical != model {
            mapped.model = m
                .models
                .ids
                .iter()
                .find(|listed| **listed == canonical)
                .map(String::as_str);
        }
    }
    if let Some(effort) = values.effort {
        let levels = if m.effort.apply.kind == "none" {
            &m.effort.levels
        } else {
            effective_effort_levels(&m.effort.levels, live)
        };
        if !levels.iter().any(|level| level == effort) {
            return Err(err("invalid_effort", "effort.levels"));
        }
        mapped.effort = Some(m.effort.mapping.get(effort).map_or(effort, String::as_str));
    }
    resolve(m, &mapped)
}

pub(crate) fn legacy_effort(value: &str, tier: &str) -> String {
    value.replace("{effort}", tier).replace("<tier>", tier)
}

pub fn offered_efforts(m: &AcpManifest) -> &[String] {
    if m.effort.apply.kind == "none" {
        &[]
    } else {
        &m.effort.levels
    }
}

/// The effort levels in force: a non-empty live list (the stored
/// probe at open, the session answer at a turn) REPLACES the
/// profile's names; the profile counts only while there is no list.
/// Open and turn both validate through this one function.
pub fn effective_effort_levels<'a>(profile: &'a [String], live: &'a [String]) -> &'a [String] {
    if live.is_empty() { profile } else { live }
}

/// What wefton says when a runtime's sessions list no effort option:
/// the same sentence the prediction refuses with, naming the version
/// and the probe.
pub fn no_effort_offered(runtime_id: &str) -> String {
    wefton_contracts::acp_live_facts::no_effort_sentence(runtime_id)
}

/// A verified manifest's choice-relevant shape for the one builder of
/// ACP facts: the same fields every prediction judges.
pub fn live_manifest_shape(m: &AcpManifest) -> wefton_contracts::acp_live_facts::LiveManifest {
    use wefton_contracts::acp_live_facts::LiveManifest;
    let kind = m.effort.apply.kind.as_str();
    LiveManifest {
        apply_none: kind == "none",
        probe_lists_levels: matches!(kind, "set_config_option" | "model_setting"),
        levels: m.effort.levels.clone(),
        static_models: (m.models.discover == "static").then(|| m.models.ids.clone()),
        models_none: m.models.kind == "none",
        model_required: m
            .launch
            .args
            .iter()
            .chain(m.launch.env.values())
            .chain(m.login.linux_env.values())
            .any(|value| value.contains("{model}")),
        effort_required: kind == "restart_arg",
    }
}

pub fn check_choice(
    m: &AcpManifest,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    check_choice_live(m, model, effort, &[])
}

/// `check_choice` with the live list in force: the open check passes
/// the stored probe, so a level the session answered is accepted at
/// open too. Without a list the profile rules, as before.
pub fn check_choice_live(
    m: &AcpManifest,
    model: Option<&str>,
    effort: Option<&str>,
    live: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let reject = |reason: &str, message: String| WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    };
    // The live levels are the input of the one core, combined by the
    // one rule every prediction uses: the stored probe replaces the
    // profile's names, the profile counts only while there is no list,
    // and a runtime that applies no effort offers none.
    let owned = wefton_contracts::acp_live_facts::offered_with_live(
        m.effort.apply.kind == "none",
        &m.effort.levels,
        live,
    );
    let levels: &[String] = &owned;
    // The launch decides with the same core the prediction uses, so the
    // two cannot differ; only the message stays launch-side.
    let verdict = wefton_contracts::launch_answer::check_manifest_choice(
        levels,
        (m.models.discover == "static").then_some(m.models.ids.as_slice()),
        m.models.kind == "none",
        m.launch
            .args
            .iter()
            .chain(m.launch.env.values())
            .chain(m.login.linux_env.values())
            .any(|v| v.contains("{model}")),
        m.effort.apply.kind == "restart_arg",
        model,
        effort,
    );
    match verdict {
        Ok(()) => Ok(()),
        Err("effort_not_supported") => {
            Err(reject("effort_not_supported", no_effort_message(m, levels)))
        }
        Err("effort_required") => {
            let choices = levels.join(", ");
            Err(reject(
                "effort_required",
                format!("Select an effort level ({choices}) / 請選擇強度（{choices}）"),
            ))
        }
        Err(reason) => Err(reject(reason, "Model is not confirmed / 未確認模型".into())),
    }
}

/// What a version that lists no effort level says: the program's own
/// answer decides, so a version that lists it is offered it.
fn no_effort_message(m: &AcpManifest, levels: &[String]) -> String {
    if levels.is_empty()
        && matches!(
            m.effort.apply.kind.as_str(),
            "set_config_option" | "model_setting"
        )
    {
        no_effort_offered(&m.id)
    } else {
        "Unsupported runtime effort / 執行環境不支援此強度".into()
    }
}

/// Version and model discovery precede selection. Only supply entries
/// whose values do not require a model or effort.
pub fn discovery_env(m: &AcpManifest) -> Result<BTreeMap<String, String>, ManifestError> {
    let mut probe = m.clone();
    probe.launch.args.clear();
    for vars in [&mut probe.launch.env, &mut probe.login.linux_env] {
        vars.retain(|_, v| !v.contains("{model}") && !v.contains("{effort}"));
    }
    Ok(launch_for(&probe, &LaunchValues::default())?.env)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every placeholder but the choice ones becomes a literal, so
    /// the pair rule is tested over all manifests without the
    /// machine's own values.
    fn neutralize_placeholders(value: &str) -> String {
        let mut out = String::new();
        let mut rest = value;
        while let Some((prefix, tail)) = rest.split_once('{') {
            out.push_str(prefix);
            match tail.split_once('}') {
                Some((key, next)) if key == "model" || key == "effort" => {
                    out.push('{');
                    out.push_str(key);
                    out.push('}');
                    rest = next;
                }
                Some((_, next)) => {
                    out.push('x');
                    rest = next;
                }
                None => {
                    out.push('{');
                    rest = tail;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// The pair rule over every embedded manifest and every missing
    /// half: a dropped value takes its bare flag with it, a kept
    /// value keeps its flag, and nothing dangles or keeps a brace.
    #[test]
    fn unnamed_pairs_go_away_whole_in_every_manifest() {
        let manifests = crate::acp_manifest::embedded_manifests();
        assert!(!manifests.is_empty());
        let combos: [(Option<&str>, Option<&str>); 4] = [
            (None, None),
            (Some("model"), None),
            (None, Some("effort")),
            (Some("model"), Some("effort")),
        ];
        for manifest in &manifests {
            let mut probe = manifest.clone();
            probe.launch.env.clear();
            probe.login.linux_env.clear();
            for arg in probe.launch.args.iter_mut() {
                *arg = neutralize_placeholders(arg);
            }
            for (model, effort) in combos {
                let values = LaunchValues { model, effort };
                let resolved = resolve(&probe, &values).expect("resolves");
                // The rule, stated on the manifest text: every
                // surviving arg must need no missing value, and every
                // dropped value's bare flag must be gone with it.
                let missing = |value: &str| {
                    model.is_none() && value.contains("{model}")
                        || effort.is_none() && value.contains("{effort}")
                };
                let mut keep = vec![true; probe.launch.args.len()];
                for (index, value) in probe.launch.args.iter().enumerate() {
                    if !missing(value) {
                        continue;
                    }
                    keep[index] = false;
                    if matches!(value.as_str(), "{model}" | "{effort}")
                        && index > 0
                        && keep[index - 1]
                    {
                        let flag = &probe.launch.args[index - 1];
                        if flag.starts_with('-')
                            && !flag.contains('=')
                            && !flag.contains(['{', '}'])
                        {
                            keep[index - 1] = false;
                        }
                    }
                }
                let mut expected = Vec::new();
                for (index, value) in probe.launch.args.iter().enumerate() {
                    if !keep[index] {
                        continue;
                    }
                    expected.push(
                        value
                            .replace("{model}", model.unwrap_or_default())
                            .replace("{effort}", effort.unwrap_or_default()),
                    );
                }
                assert_eq!(
                    resolved.args, expected,
                    "{} model={model:?} effort={effort:?}",
                    manifest.id,
                );
                for arg in &resolved.args {
                    assert!(
                        !arg.contains("{model}") && !arg.contains("{effort}"),
                        "{} keeps a choice placeholder: {arg}",
                        manifest.id,
                    );
                }
            }
        }
    }

    #[test]
    fn missing_value_drops_its_whole_pair() {
        // The rule on a form no embedded manifest has: each missing
        // value drops its bare flag, kept pairs and bare words stay.
        let mut manifest = crate::acp_manifest::manifest_for("meta.muse").expect("meta.muse");
        manifest.launch.args = [
            "run",
            "--stdio",
            "--model={model}",
            "--effort",
            "{effort}",
            "tail",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let named = LaunchValues {
            model: Some("m"),
            effort: Some("e"),
        };
        let resolved = resolve(&manifest, &named).expect("resolves");
        assert_eq!(
            resolved.args,
            ["run", "--stdio", "--model=m", "--effort", "e", "tail"]
        );
        let unnamed = resolve(&manifest, &LaunchValues::default()).expect("resolves");
        assert_eq!(unnamed.args, ["run", "--stdio", "tail"]);
        let model_only = resolve(
            &manifest,
            &LaunchValues {
                model: Some("m"),
                effort: None,
            },
        )
        .expect("resolves");
        assert_eq!(model_only.args, ["run", "--stdio", "--model=m", "tail"]);
    }

    #[test]
    fn acp_unnamed_model_keeps_stdio_in_both_argument_forms() {
        let mut manifest = crate::acp_manifest::manifest_for("meta.muse").expect("meta.muse");
        for args in [
            &["--stdio", "--model={model}"][..],
            &["--stdio", "--model", "{model}"][..],
        ] {
            manifest.launch.args = args.iter().map(|arg| (*arg).into()).collect();
            let resolved = launch_for(&manifest, &LaunchValues::default()).expect("resolves");
            assert_eq!(resolved.args, ["--stdio"], "{args:?}");
        }
    }

    #[test]
    fn muse_acp_unnamed_effort_leaves_no_dangling_c_flag() {
        let manifest = crate::acp_manifest::manifest_for("meta.muse").expect("meta.muse");
        let resolved = launch_for(&manifest, &LaunchValues::default()).expect("resolves");
        assert!(
            !resolved.args.iter().any(|arg| arg == "-c"),
            "dangling -c flag in args: {:?}",
            resolved.args,
        );
        assert!(
            !resolved
                .args
                .iter()
                .any(|arg| arg.contains("reasoning_effort")),
            "dangling effort value in args: {:?}",
            resolved.args,
        );
    }
}
