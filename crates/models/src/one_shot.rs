use crate::models_catalog::{DiscoveredEntry, DiscoveryParser, EFFORT_SCALE, listed_efforts};
use crate::models_discovery::{is_available_header, is_model_id, usage_line};
use crate::models_sync_exec::{DiscoveryCaptureOutcome, DiscoveryExecutor, capture_command};
use std::time::Duration;
use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::runtime_list::aliases::AGY_CANONICAL_ID;
use wefton_feature_ports::plugins::ManifestEntry;
use wefton_foundation::core_error::WeftonError;

pub(crate) fn ready_path(entry: &ManifestEntry) -> Option<&str> {
    if !matches!(entry.id.as_str(), "meta.muse" | "google.agy") || entry.state != PluginState::Ready
    {
        return None;
    }
    entry.path.as_deref().filter(|path| !path.is_empty())
}

pub(crate) const MUSE_ALTERNATES: [&str; 5] = [
    "muse-wonder-1.0",
    "muse-wonder-full-1.0",
    "muse-ember-1.1",
    "muse-ember-1.0",
    "muse-spark-1.2",
];

pub(crate) fn profile_default(entry: &ManifestEntry) -> Option<DiscoveredEntry> {
    let record = wefton_contracts::runtime_start::record(&entry.id)?;
    let model = record["default_model"].as_str()?;
    Some(DiscoveredEntry {
        cli: short_cli(&entry.id).into(),
        model: model.into(),
        efforts: vec![record["default_effort"].as_str()?.into()],
        cli_id: model.into(),
        free: None,
        raw_observations: vec![],
        probed_binary_hash: None,
        probed_sign_in: None,
        levels_source: None,
    })
}

// Only read-only list, help and profile commands are used here. No prompt, session,
// auto-update, or API key is passed to the admitted executable.
fn muse_command(
    executor: &DiscoveryExecutor,
    path: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<DiscoveryCaptureOutcome, WeftonError> {
    let args = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
    capture_command(
        executor,
        "meta.muse",
        (path, &args),
        timeout,
        &wefton_contracts::runtime_start::no_update_env("meta.muse")
            .into_iter()
            .collect(),
    )
}

pub(crate) fn muse_list(
    executor: &DiscoveryExecutor,
    path: &str,
    timeout: Duration,
) -> Result<DiscoveryCaptureOutcome, WeftonError> {
    muse_command(executor, path, &["exec", "--list-models"], timeout)
}

// Only the fixed read-only top-level flags are used here. No prompt,
// conversation, or API key is passed to the admitted executable.
fn agy_command(
    executor: &DiscoveryExecutor,
    path: &str,
    args: &[String],
    timeout: Duration,
) -> Result<DiscoveryCaptureOutcome, WeftonError> {
    capture_command(
        executor,
        "google.agy",
        (path, args),
        timeout,
        &Default::default(),
    )
}

/// Agy rows from the program's own `models` list: tab-separated
/// `id\tlabel` rows, effort variants as `base-level` ids. Rows
/// without a level suffix (the orchestrators) carry the session
/// effort levels from `--help`; rows with suffixes keep their own.
fn agy_models(
    entry: &ManifestEntry,
    executor: &DiscoveryExecutor,
    path: &str,
    timeout: Duration,
    allow_default: bool,
) -> Result<Option<Vec<DiscoveredEntry>>, WeftonError> {
    let fallback = |levels: &[String]| {
        let mut row = profile_default(entry)?;
        if !levels.is_empty() {
            row.efforts = levels.to_vec();
        }
        allow_default.then_some(vec![row])
    };
    let elapsed = executor.clock.elapsed_origin();
    let stdout = optional_output(agy_command(executor, path, &["models".into()], timeout)?);
    if !allow_default
        && (stdout.trim().is_empty()
            || stdout
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !is_available_header(line))
                .any(|line| {
                    line.split_once('\t').is_none_or(|(id, label)| {
                        !is_model_id(id.trim()) || label.trim().is_empty()
                    })
                }))
    {
        return Ok(None);
    }
    let remaining = timeout.saturating_sub(elapsed());
    // Antigravity writes usage to stderr even when --help succeeds.
    let session_levels = if remaining.as_millis() == 0 {
        Vec::new()
    } else {
        match agy_command(executor, path, &["--help".into()], remaining)? {
            DiscoveryCaptureOutcome::Exited {
                exit_code: Some(0),
                stdout,
                stderr_tail,
            } => listed_efforts(&stdout)
                .or_else(|| listed_efforts(&stderr_tail))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    let cli = short_cli(&entry.id);
    let Ok(mut rows) = crate::models_catalog::parse_discovery_levels(
        DiscoveryParser::TabEffortLines,
        &stdout,
        cli,
        Some(&session_levels),
    ) else {
        return Ok(fallback(&session_levels));
    };
    if rows.is_empty() {
        return Ok(fallback(&session_levels));
    }
    apply_session_levels(&mut rows, &session_levels);
    Ok(Some(rows))
}

/// Rows without a level suffix (the orchestrators) carry the session
/// effort levels; a row that already names a level (`family-high`)
/// did not fold into its family, so it keeps its own efforts and
/// never inherits the session's.
fn apply_session_levels(rows: &mut [DiscoveredEntry], session: &[String]) {
    if session.is_empty() {
        return;
    }
    for row in rows {
        if row.efforts.is_empty() && !has_level_suffix(&row.cli_id, session) {
            row.efforts = session.to_vec();
        }
    }
}

fn has_level_suffix(id: &str, session: &[String]) -> bool {
    session
        .iter()
        .map(String::as_str)
        .chain(EFFORT_SCALE)
        .any(|level| {
            !level.is_empty()
                && id
                    .len()
                    .checked_sub(level.len())
                    .and_then(|start| id.split_at_checked(start))
                    .is_some_and(|(stem, suffix)| {
                        stem.ends_with('-') && suffix.eq_ignore_ascii_case(level)
                    })
        })
}

// Only a confirmed, successful exit can supply catalog data. Propagate
// admission and process supervision errors (including uncertain spawns).
fn optional_output(outcome: DiscoveryCaptureOutcome) -> String {
    match outcome {
        DiscoveryCaptureOutcome::Exited {
            exit_code: Some(0),
            stdout,
            ..
        } => stdout,
        _ => String::new(),
    }
}

pub(crate) fn models(
    entry: &ManifestEntry,
    executor: &DiscoveryExecutor,
    timeout: Duration,
) -> Result<Option<Vec<DiscoveredEntry>>, WeftonError> {
    models_with_default(entry, executor, timeout, true)
}

pub(crate) fn fresh_models(
    entry: &ManifestEntry,
    executor: &DiscoveryExecutor,
    timeout: Duration,
) -> Result<Option<Vec<DiscoveredEntry>>, WeftonError> {
    models_with_default(entry, executor, timeout, false)
}

fn models_with_default(
    entry: &ManifestEntry,
    executor: &DiscoveryExecutor,
    timeout: Duration,
    allow_default: bool,
) -> Result<Option<Vec<DiscoveredEntry>>, WeftonError> {
    let Some(path) = ready_path(entry) else {
        return Ok(None);
    };
    if entry.id == "google.agy" {
        return agy_models(entry, executor, path, timeout, allow_default);
    }
    let elapsed = executor.clock.elapsed_origin();
    let stdout = optional_output(muse_list(executor, path, timeout)?);
    let ids: Vec<_> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    // The throwaway home cannot list account models. Help and profiles
    // still work offline, but a profile alone never proves a model exists.
    let Some(default) = profile_default(entry) else {
        return Ok(None);
    };
    let mut rows = if ids.is_empty() || usage_line(&stdout) || !ids.iter().all(|id| is_model_id(id))
    {
        if !allow_default {
            return Ok(None);
        }
        vec![DiscoveredEntry {
            efforts: ["low", "medium", "high"].map(String::from).to_vec(),
            levels_source: Some("record".into()),
            ..default
        }]
    } else {
        let mut seen = std::collections::BTreeSet::new();
        ids.into_iter()
            .filter(|id| seen.insert(*id))
            .map(|id| DiscoveredEntry {
                cli: "muse".into(),
                model: id.into(),
                cli_id: id.into(),
                efforts: default.efforts.clone(),
                free: None,
                raw_observations: vec![(id.into(), None, id.into())],
                probed_binary_hash: None,
                probed_sign_in: None,
                levels_source: None,
            })
            .collect()
    };
    let remaining = timeout.saturating_sub(elapsed());
    if remaining.as_millis() == 0 {
        return Ok(Some(rows));
    }
    let help = muse_command(executor, path, &["exec", "--help"], remaining)?;
    let Some(levels) = listed_efforts(&optional_output(help)) else {
        return Ok(Some(rows));
    };
    if rows[0].raw_observations.is_empty() {
        let spark = rows[0].clone();
        rows.extend(MUSE_ALTERNATES.map(|id| DiscoveredEntry {
            model: id.into(),
            cli_id: id.into(),
            ..spark.clone()
        }));
    }
    // Share one deadline across all models. Never publish a partial sweep.
    if rows.len().saturating_mul(levels.len()) > 512 {
        crate::models_sync_exec::require_stdout(DiscoveryCaptureOutcome::OutputLimit)?;
    }
    for row in &mut rows {
        row.levels_source = None;
        row.efforts.clear();
        for level in &levels {
            let remaining = timeout.saturating_sub(elapsed());
            let outcome = if remaining.as_millis() == 0 {
                DiscoveryCaptureOutcome::TimedOut
            } else {
                let args = ["model-profile", "show", &row.cli_id, "--effort", level];
                muse_command(executor, path, &args, remaining)?
            };
            if let DiscoveryCaptureOutcome::Exited {
                exit_code: Some(code),
                ..
            } = outcome
                && code != 0
            {
                continue;
            }
            let profile = crate::models_sync_exec::require_stdout(outcome)?;
            let field = |key: &str| {
                profile
                    .lines()
                    .find_map(|line| line.trim().strip_prefix(key).map(str::trim))
            };
            if field("model:") == Some(row.cli_id.as_str())
                && field("effort:") == Some(level.as_str())
            {
                crate::models_discovery::push_unique(&mut row.efforts, level);
            }
        }
    }
    Ok(Some(rows))
}

/// Discovery rows spell the runtime the program spells itself (`muse`,
/// `agy`): the short form of the canonical id from the alias table.
fn short_cli(canonical: &str) -> &str {
    canonical.rsplit('.').next().unwrap_or(canonical)
}

pub(crate) fn muse_source(row: &DiscoveredEntry) -> Option<&'static str> {
    if row.cli == "muse" {
        return Some(if row.raw_observations.is_empty() {
            "muse-default-fallback"
        } else {
            "muse-exec-list-models"
        });
    }
    (row.cli == short_cli(AGY_CANONICAL_ID)).then_some(if row.raw_observations.is_empty() {
        "agy-default-fallback"
    } else {
        "agy-models-list"
    })
}

pub(crate) fn is_default_fallback(source: &str) -> bool {
    matches!(source, "muse-default-fallback" | "agy-default-fallback")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cli_id: &str, efforts: &[&str]) -> DiscoveredEntry {
        DiscoveredEntry {
            cli: "google.agy".into(),
            model: cli_id.into(),
            efforts: efforts.iter().map(|level| level.to_string()).collect(),
            cli_id: cli_id.into(),
            free: None,
            raw_observations: vec![],
            probed_binary_hash: None,
            probed_sign_in: None,
            levels_source: None,
        }
    }

    #[test]
    fn session_levels_skip_rows_that_already_name_a_level() {
        // The real `agy --help` names low|medium|high|xhigh while `agy
        // models` lists `-high` and `-max` variants.
        let session: Vec<String> = ["low", "medium", "high", "xhigh"]
            .iter()
            .map(|level| level.to_string())
            .collect();
        let mut rows = [
            row("gemini-4-neon-high", &[]),
            row("gemini-4-neon-max", &[]),
            row("gemini-pro-orchestrator", &[]),
            row("gemini-4-neon", &["high", "max"]),
        ];
        apply_session_levels(&mut rows, &session);
        assert!(rows[0].efforts.is_empty(), "unfolded -high keeps its own");
        assert!(rows[1].efforts.is_empty(), "unfolded -max keeps its own");
        assert_eq!(rows[2].efforts, session, "orchestrator carries the session");
        assert_eq!(rows[3].efforts, ["high", "max"], "folded row untouched");
    }

    #[test]
    fn unfolded_hyphenated_level_does_not_inherit_session_levels() {
        let mut rows = [row("family-extra-deep", &[])];
        apply_session_levels(&mut rows, &["low".into(), "extra-deep".into()]);
        assert!(rows[0].efforts.is_empty());
    }

    #[test]
    fn session_levels_stamp_nothing_when_the_session_names_none() {
        let mut rows = [row("gemini-pro-orchestrator", &[])];
        apply_session_levels(&mut rows, &[]);
        assert!(rows[0].efforts.is_empty());
    }
}
