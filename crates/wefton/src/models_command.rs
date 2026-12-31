//! `models list`: the stored model catalog and when it was last read.

use crate::n01_commands::shared::{Flags, failure, with_services};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// A catalog read longer ago than this is called old.
const OLD: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

fn usage() -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        "usage: wefton models list [--runtime <id>] [--json] (reading the list again: wefton maintenance) / 用法：wefton models list [--runtime <id>] [--json]（重新讀取清單：wefton maintenance）",
        "usage_error",
    )
}

pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_feature_ports::commands::flags::MODELS_LIST;
    if args.get(1).map(String::as_str) != Some("list") {
        return Err(usage());
    }
    // The user asks about freshness: set the look clock anew.
    crate::app_entry::list_look::note_look_event_at(
        &context.data_dir,
        std::time::SystemTime::now(),
    );
    let flags = Flags::parse_declared(args.get(2..).unwrap_or_default(), MODELS_LIST)?;
    if !flags.words.is_empty() {
        return Err(usage());
    }
    let runtime = flags.value("runtime");
    let (entries, shown, read_at, previous_read) = with_services(context, None, |set, _| {
        let (state, execution) = crate::n01_commands::imp::inputs_of(set)?;
        // The user asked: look now unless a look just happened, so the
        // list below and the next launch are not needlessly stale.
        crate::app_entry::list_look::note_and_look_when_due(
            state.state.as_ref(),
            &execution.http,
            &state.data_dir,
            execution.clock.now(),
        );
        let catalog = match state.state.store().get("model-policy", "policy")? {
            Some(row) => {
                wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(
                    row.fields,
                ))?
                .catalog
            }
            None => Vec::new(),
        };
        let wefton_models::models_catalog::CatalogView {
            current: mut catalog,
            previous,
            read_versions,
        } = crate::app_entry::live_efforts::catalog_view(catalog, state.state.as_ref());
        // The person's pi routes are models too: spawn and dispatch
        // validate `--model <route>` against the same rows, so the
        // printed list shows them beside the probed catalog. The
        // runtime compares canonically on both sides, so a probed row
        // and a route row share one name however either was written.
        for route in crate::api_route_command::pi_route_rows(&context.data_dir) {
            if catalog.iter().any(|entry| {
                wefton_contracts::runtime_list::aliases::canonical_runtime_id(&entry.cli)
                    == wefton_contracts::runtime_list::aliases::canonical_runtime_id(&route.runtime)
                    && entry.model == route.model
            }) {
                continue;
            }
            catalog.push(wefton_model_rules::model_policy::CatalogEntry {
                cli: route.runtime,
                model: route.model,
                efforts: route.efforts,
                cli_id: route.cli_id,
                alias_for: None,
                price: None,
                effort_multipliers: None,
                tier_evidence: None,
                tier_override: None,
                available: None,
                discovery_source: None,
                raw_ids: Vec::new(),
                tier_provenance: None,
                price_provenance: None,
                usage_provenance: None,
                research_state: None,
                probed_at: None,
                probed_binary_hash: None,
                probed_sign_in: None,
            });
        }
        let read_at = state
            .state
            .audit()
            .read_actions(&["models.sync"], &mut |_| {})?
            .into_iter()
            .filter(counts_as_read)
            .map(|event| event.ts)
            .next_back();
        let entries: Vec<_> = catalog
            .into_iter()
            .filter(|entry| runtime_selected(&entry.cli, runtime))
            .collect();
        // Whatever the list shows can start: efforts narrow to what the
        // launch takes, and rows no role can start read unavailable.
        let os = std::env::consts::OS;
        let rows: Vec<wefton_contracts::launch_answer::CatalogRow> = entries
            .iter()
            .map(|entry| wefton_contracts::launch_answer::CatalogRow {
                model: entry.model.clone(),
                cli_id: entry.cli_id.clone(),
                efforts: entry.efforts.clone(),
                namespace: entry.cli.clone(),
            })
            .collect();
        let full_ids = wefton_contracts::runtime_roles::RuntimeRoleTable::shipped().runtime_ids();
        // Community manifests, read once per row cli: a row whose short
        // cli names an admitted community runtime is judged with its
        // manifest (an `apply: none` manifest shows no levels).
        let mut community_by_cli: std::collections::BTreeMap<
            String,
            (
                String,
                Option<wefton_contracts::acp_live_facts::LiveManifest>,
            ),
        > = std::collections::BTreeMap::new();
        let shown: Vec<_> = entries
            .iter()
            .map(|entry| {
                let (canon, shape) = community_by_cli
                    .entry(entry.cli.clone())
                    .or_insert_with(|| community_canon(state.state.as_ref(), &entry.cli, &full_ids))
                    .clone();
                // The same facts open and dispatch judge: the live levels
                // the last probe stored for this model are the offered
                // set; the manifest's list counts only where nothing was
                // probed.
                let acp = wefton_contracts::acp_live_facts::acp_input_for(
                    os,
                    &canon,
                    shape.as_ref(),
                    &rows,
                    Some(entry.model.as_str()),
                );
                let startable = ["worker", "reviewer"].iter().any(|role| {
                    matches!(
                        wefton_contracts::launch_answer::answer(
                            &wefton_contracts::launch_answer::StartQuery {
                                runtime: &canon,
                                role,
                                os,
                                model: Some(entry.model.as_str()),
                                effort: None,
                                network: None,
                                machine: wefton_contracts::launch_answer::MachineFacts::default(),
                                catalog: &rows,
                                acp: acp.clone(),
                                agent: None,
                            }
                        ),
                        wefton_contracts::launch_answer::StartAnswer::Launch(_)
                    )
                });
                let launchable = || {
                    wefton_contracts::launch_answer::launchable_efforts(
                        &canon,
                        os,
                        &entry.efforts,
                        &acp,
                    )
                };
                // Levels show for the models they are known for: a
                // session-probed runtime told its list for its current
                // model, or per model through a model setting. Any
                // other row shows not told, never a copied list.
                let (efforts, unknown, source) =
                    if wefton_transports::acp_manifest::session_probed_runtime(&canon) {
                        match entry.discovery_source.as_deref() {
                            Some(known)
                                if known
                                    == wefton_models::models_catalog::LEVELS_SESSION_CURRENT =>
                            {
                                (launchable(), false, Some("session/new current model"))
                            }
                            Some(known)
                                if known
                                    == wefton_models::models_catalog::LEVELS_SESSION_MODEL_SETTING =>
                            {
                                (launchable(), false, Some("session/new model setting"))
                            }
                            Some(known)
                                if known
                                    == wefton_models::models_catalog::LEVELS_SHIPPED_DEFAULT =>
                            {
                                (launchable(), false, Some("shipped default"))
                            }
                            _ => (Vec::new(), true, None),
                        }
                    } else {
                        (launchable(), false, None)
                    };
                (
                    entry.available.unwrap_or(true) && startable,
                    efforts,
                    unknown,
                    source,
                    entry.probed_at.and_then(|_| read_versions.get(&entry.cli).cloned()),
                )
            })
            .collect();
        let previous_read = entries.iter().any(|r| previous.contains(&r.cli));
        Ok((entries, shown, read_at, previous_read))
    })?;
    let seconds = read_at.and_then(|at| {
        at.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|since| since.as_secs())
    });
    let old = previous_read || read_at.is_none_or(|at| at.elapsed().is_ok_and(|age| age > OLD));
    let note = if entries.iter().any(|r| {
        r.discovery_source.as_deref() == Some("agy-default-fallback") && r.available != Some(false)
    }) {
        Some(
            "Antigravity lists models only after sign-in. Wefton uses its own list. / Antigravity 登入後才會列出模型，Wefton 使用內建清單。",
        )
    } else {
        catalog_note(entries.is_empty(), old, runtime)
    };
    let write = |out: &mut dyn Write, line: String| {
        writeln!(out, "{line}")
            .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "output_failed"))
    };
    if flags.has("json") {
        let models: Vec<_> = entries
            .iter()
            .zip(shown.iter())
            .map(|(entry, (available, efforts, unknown, source, version))| {
                let mut model = serde_json::Map::new();
                model.insert(
                    "runtime".into(),
                    serde_json::json!(runtime_shown(&entry.cli)),
                );
                model.insert("model".into(), serde_json::json!(entry.model));
                model.insert("efforts".into(), serde_json::json!(efforts));
                model.insert("available".into(), serde_json::json!(available));
                model.insert(
                    "probedAtUnixSeconds".into(),
                    serde_json::json!(entry.probed_at),
                );
                if let Some(version) = version {
                    model.insert("readWithVersion".into(), serde_json::json!(version));
                }
                if *unknown {
                    model.insert("effortsUnknown".into(), serde_json::json!(true));
                }
                if let Some(source) = source {
                    model.insert("effortsSource".into(), serde_json::json!(source));
                }
                serde_json::Value::Object(model)
            })
            .collect();
        let report = serde_json::json!({
            "readAtUnixSeconds": seconds,
            "stale": old,
            "note": note,
            "models": models,
        });
        write(out, report.to_string())?;
    } else {
        let read = read_at.map_or_else(
            || "never / 從未".to_owned(),
            |at| humanize(at.elapsed().unwrap_or_default()),
        );
        write(out, format!("Read / 讀取時間: {read}"))?;
        let held = wefton_foundation::redact::held_value_registry();
        let plain = |raw: &str| {
            wefton_contracts::outside_text::OutsideText::new(raw).plain_for_person(
                &held,
                wefton_contracts::outside_text::PersonStyle::OneLine,
                200,
            )
        };
        for (entry, (available, efforts, unknown, source, version)) in
            entries.iter().zip(shown.iter())
        {
            let unavailable = if !available {
                "  (unavailable / 無法使用)"
            } else {
                ""
            };
            let previous = version.as_ref().map_or_else(String::new, |v| {
                format!("  (read with version {} / 讀取版本 {})", plain(v), plain(v))
            });
            let clean_efforts: Vec<String> = efforts.iter().map(|e| plain(e)).collect();
            write(
                out,
                format!(
                    "{}  {}  {}{unavailable}{}{previous}",
                    plain(&runtime_shown(&entry.cli)),
                    plain(&entry.model),
                    efforts_cell(*unknown, &clean_efforts, &plain(&entry.cli), *source),
                    probed_suffix(entry.probed_at, std::time::SystemTime::now()),
                ),
            )?;
        }
        if let Some(note) = note {
            write(out, note.to_owned())?;
        }
    }
    Ok(ExitCode::Success)
}

fn catalog_note(empty: bool, old: bool, runtime: Option<&str>) -> Option<&'static str> {
    if empty && runtime.is_some() {
        Some("No models match the selected runtime. / 沒有符合所選執行環境的模型。")
    } else if empty {
        Some(
            "The model list is empty; run `wefton maintenance` to read it. / 模型清單是空的；請執行 `wefton maintenance` 讀取。",
        )
    } else if old {
        Some(
            "The model list may be out of date; run `wefton maintenance` to read it again. / 模型清單可能已過時；請執行 `wefton maintenance` 重新讀取。",
        )
    } else {
        None
    }
}

/// A row's canonical runtime plus its admitted community manifest's
/// shape, when this data dir admits one: a row whose cli names a
/// community runtime is judged with its manifest (an `apply: none`
/// manifest shows no levels). Unadmitted rows keep the shipped
/// canonical id and no shape.
fn community_canon(
    state: &dyn wefton_state_ports::store::StatePorts,
    cli: &str,
    full_ids: &[String],
) -> (
    String,
    Option<wefton_contracts::acp_live_facts::LiveManifest>,
) {
    let canon = wefton_contracts::launch_answer::canon_runtime(cli, full_ids);
    let full = if cli.starts_with("unverified.") {
        cli.to_owned()
    } else if cli.contains('.') {
        return (canon, None);
    } else {
        format!("unverified.{cli}")
    };
    let root = state.filesystem().bound_data_root().ok();
    let plan = root.and_then(|root| {
        crate::app_entry::runtime_launch::checked_plan(
            state,
            &root.to_string_lossy(),
            &full,
            std::time::SystemTime::now(),
        )
        .ok()
    });
    match plan {
        Some(plan) => (
            full,
            Some(wefton_transports::acp_manifest::live_manifest_shape(
                &plan.manifest,
            )),
        ),
        None => (canon, None),
    }
}

/// The levels cell of one row: known levels with the source that
/// told them, or which runtime did not tell them (checked again at
/// the start of a turn).
fn efforts_cell(unknown: bool, efforts: &[String], cli: &str, source: Option<&str>) -> String {
    if unknown {
        format!(
            "[not told by {cli}; checked at the start of a turn / 未由 {cli} 告知；將於回合開始時確認]"
        )
    } else if let Some(source) = source {
        format!("[{}] ({source})", efforts.join(", "))
    } else {
        format!("[{}]", efforts.join(", "))
    }
}

fn humanize(age: std::time::Duration) -> String {
    let hours = age.as_secs() / 3600;
    format!("{hours} h ago / {hours} 小時前")
}

/// One name per runtime: the flag accepts the short or the canonical id,
/// and the list always shows the canonical one.
fn runtime_shown(cli: &str) -> String {
    wefton_contracts::runtime_list::aliases::canonical_runtime_id(cli)
}

fn runtime_selected(entry_cli: &str, wanted: Option<&str>) -> bool {
    wanted.is_none_or(|runtime| {
        wefton_contracts::runtime_list::aliases::canonical_runtime_id(entry_cli)
            == wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime)
    })
}

/// The per-row age suffix: a failed background look keeps the old
/// list, and the list says how old it is. Rows no probe ever wrote
/// (None) show nothing.
fn probed_suffix(probed_at: Option<u64>, now: std::time::SystemTime) -> String {
    let Some(at) = probed_at else {
        return String::new();
    };
    let age = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(at))
        .and_then(|at| now.duration_since(at).ok())
        .unwrap_or_default();
    format!("  (read {})", humanize(age))
}

/// Only a sync that actually read counts as a read: a failed or skipped
/// attempt must not hide a stale catalog.
fn counts_as_read(event: &wefton_state_ports::audit::AuditRecord) -> bool {
    let JsonValue::Object(data) = &event.data else {
        return false;
    };
    matches!(
        data.get("outcome"),
        Some(JsonValue::String(outcome)) if outcome == "applied" || outcome == "dry_run"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::audit::AuditRecord;

    #[test]
    fn empty_runtime_filter_names_no_matches_in_both_languages() {
        let note = catalog_note(true, false, Some("missing.runtime")).unwrap();
        assert!(note.contains("No models match"), "{note}");
        assert!(note.contains("沒有符合"), "{note}");
        assert!(!note.contains("list is empty"), "{note}");
    }

    fn event(outcome: Option<&str>) -> AuditRecord {
        let data = outcome.map_or(JsonValue::Null, |outcome| {
            JsonValue::Object(
                [("outcome".to_owned(), JsonValue::String(outcome.to_owned()))]
                    .into_iter()
                    .collect(),
            )
        });
        AuditRecord {
            seq: 0,
            ts: std::time::SystemTime::now(),
            actor: "human:test".into(),
            action: "models.sync".into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        }
    }

    #[test]
    fn short_and_canonical_runtime_ids_select_and_show_one_name() {
        assert_eq!(runtime_shown("muse"), "meta.muse".to_string());
        assert_eq!(runtime_shown("meta.muse"), "meta.muse".to_string());
        for wanted in ["muse", "meta.muse"] {
            assert!(
                runtime_selected("muse", Some(wanted)),
                "stored short id, flag {wanted}"
            );
            assert!(
                runtime_selected("meta.muse", Some(wanted)),
                "stored canonical id, flag {wanted}"
            );
        }
        assert!(runtime_selected("muse", None));
        assert!(!runtime_selected("muse", Some("codex")));
        assert!(!runtime_selected("muse", Some("openai.codex")));
    }

    #[test]
    fn probed_rows_say_how_old_they_are() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(200_000);
        assert_eq!(probed_suffix(None, now), "");
        let suffix = probed_suffix(Some(200_000 - 30 * 3600), now);
        assert!(suffix.contains("30 h ago"), "{suffix}");
        // A stamp from the future reads as just now, never negative.
        assert!(probed_suffix(Some(200_000 + 60), now).contains("0 h ago"));
    }

    #[test]
    fn only_syncs_that_read_count_as_reads() {
        assert!(counts_as_read(&event(Some("applied"))));
        assert!(counts_as_read(&event(Some("dry_run"))));
        for outcome in [None, Some("nothing_ran"), Some("not_run"), Some("failed")] {
            assert!(!counts_as_read(&event(outcome)), "{outcome:?}");
        }
    }

    #[test]
    fn session_probed_runtimes_are_grok_and_copilot() {
        // Only Grok and Copilot read their lists through a live ACP
        // session; Codex and the rest never see the session probe.
        use wefton_transports::acp_manifest::session_probed_runtime;
        assert!(session_probed_runtime("github.copilot"));
        assert!(session_probed_runtime("xai.grok"));
        for runtime in [
            "openai.codex",
            "meta.muse",
            "google.agy",
            "pi.pi",
            "unverified.demo",
            "unknown.runtime",
        ] {
            assert!(!session_probed_runtime(runtime), "{runtime}");
        }
    }

    #[test]
    fn levels_cells_name_their_source_or_who_did_not_tell() {
        assert_eq!(
            efforts_cell(true, &[], "copilot", None),
            "[not told by copilot; checked at the start of a turn / 未由 copilot 告知；將於回合開始時確認]",
        );
        assert_eq!(
            efforts_cell(
                false,
                &["low".to_string(), "high".to_string()],
                "copilot",
                Some("session/new current model"),
            ),
            "[low, high] (session/new current model)",
        );
        assert_eq!(
            efforts_cell(
                false,
                &["low".to_string(), "high".to_string()],
                "copilot",
                Some("shipped default"),
            ),
            "[low, high] (shipped default)",
        );
        assert_eq!(
            efforts_cell(
                false,
                &["low".to_string(), "high".to_string()],
                "codex",
                None
            ),
            "[low, high]",
        );
        assert_eq!(efforts_cell(false, &[], "codex", None), "[]");
    }
}
