use super::{SessionCoordinator, model_retirement, seat_start::SeatStartCheck};
use wefton_contracts::{launch_answer::CatalogRow, wire_model::WireModelId};
use wefton_feature_ports::models::ModelService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) const CATALOG_UNAVAILABLE: &str = "model_catalog_unavailable";

fn invalid(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "session model selection is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PinAvailability {
    Offered,
    GoneWithFollower {
        pin: String,
        follower: String,
        effort: Option<String>,
    },
    GoneWithoutFollower {
        pin: String,
        repair: Option<(String, Option<String>)>,
    },
    Unknown,
    /// The call named its own model or effort: validated as itself
    /// against the catalogue. The stored pin is untouched: no switch,
    /// no hold, no release, no notice.
    Named,
}

pub(super) struct Selection {
    pub(super) availability: PinAvailability,
    pub(super) wire: Option<WireModelId>,
    pub(super) effort: Option<String>,
}

pub(super) fn for_seat(
    coordinator: &SessionCoordinator,
    check: &SeatStartCheck<'_>,
) -> Result<Selection, WeftonError> {
    with_route_default(coordinator, check, None)
}

pub(super) fn with_route_default(
    coordinator: &SessionCoordinator,
    check: &SeatStartCheck<'_>,
    route_default: Option<&wefton_state_ports::stall_zero::ModelFlags>,
) -> Result<Selection, WeftonError> {
    let models = coordinator._services.as_ref();
    let runtime = check.runtime();
    let catalog = if check.settings() == (None, None)
        && route_default.is_none_or(|route| !route.named())
    {
        Default::default()
    } else {
        match models.seat_model_catalog(runtime) {
            Ok(catalog) => catalog,
            Err(mut error) if check.model_override.is_some() || check.effort_override.is_some() => {
                error.message = format!(
                    "Cannot read the model catalogue for {runtime}: {} / 無法讀取模型目錄",
                    error.message,
                );
                error.details.insert(
                    "reason".into(),
                    JsonValue::String(CATALOG_UNAVAILABLE.into()),
                );
                return Err(error);
            }
            Err(_) => Default::default(),
        }
    };
    let rows = &catalog.offered;
    let lookup = |model: &str| WireModelId::resolve(runtime, rows, Some(model));
    let mut effective = None;
    let mut availability = PinAvailability::Unknown;
    if let Some(pin) = check.pin() {
        let pinned = check.pinned_cli_id().unwrap_or(pin);
        let label_wire = lookup(pin);
        let namespace = wefton_contracts::launch_answer::preferred_namespace(rows, runtime);
        effective = if rows.iter().any(|row| {
            row.namespace == namespace
                && label_wire.as_deref() == Some(row.cli_id.as_deref().unwrap_or(&row.model))
        }) {
            label_wire
        } else {
            lookup(pinned)
        };
        let community = runtime
            .strip_prefix("unverified.")
            .and_then(|slug| community_live_manifest(coordinator._store.as_ref(), slug));
        availability = decide_pin(
            runtime,
            pin,
            pinned,
            check.pinned_effort(),
            &catalog,
            models.catalog_is_old(),
            None,
            community.as_ref(),
            || {
                if check.retired_pin().is_some() {
                    None
                } else {
                    model_retirement::named_follower(coordinator, runtime, pinned)
                        .filter(|follower| lookup(follower) != effective)
                }
            },
            || {
                check.retired_pin().is_some_and(|retired| {
                    model_retirement::named_follower(coordinator, runtime, retired).as_deref()
                        == Some(pinned)
                })
            },
        );
        // A catalogue already present at the live refusal cannot restore a pin.
        if availability == PinAvailability::Offered
            && check
                .retirement_list_revision()
                .is_some_and(|previous| catalog.revision.unwrap_or_default() <= previous)
        {
            availability = PinAvailability::Unknown;
        }
    }
    decide_turn(
        coordinator,
        check,
        rows,
        effective,
        availability,
        route_default,
    )
}

impl Selection {
    pub(super) fn holds(&self, check: &SeatStartCheck<'_>) -> bool {
        matches!(
            self.availability,
            PinAvailability::GoneWithoutFollower { .. }
        ) || (self.availability == PinAvailability::Unknown && check.retirement_hold().is_some())
    }
}

/// A choice made by a caller belongs to this turn. Only an unnamed turn can
/// follow, set a hold, or clear one when the catalogue offers the pin again.
fn decide_turn(
    coordinator: &SessionCoordinator,
    check: &SeatStartCheck<'_>,
    rows: &[CatalogRow],
    effective: Option<WireModelId>,
    availability: PinAvailability,
    route_default: Option<&wefton_state_ports::stall_zero::ModelFlags>,
) -> Result<Selection, WeftonError> {
    use wefton_state_ports::stall_zero::ModelFlags;

    let runtime = check.runtime();
    let validate = |model, effort, origin| {
        validate_rows(
            coordinator._services.as_ref(),
            Some(coordinator._store.as_ref()),
            runtime,
            check.agent_id,
            &check.role(),
            model,
            effort,
            rows,
            origin,
        )
    };
    let lookup = |model| WireModelId::resolve(runtime, rows, model);
    let seat_effort = check.pinned_effort();
    let flags = ModelFlags {
        model: check.model_override.map(str::to_owned),
        effort: check.effort_override.map(str::to_owned),
    };
    if flags.named() {
        let (model, seat_filled_effort) = check.settings();
        let namespace = wefton_contracts::launch_answer::preferred_namespace(rows, runtime);
        let names: Vec<_> = rows
            .iter()
            .filter(|row| row.namespace == namespace)
            .map(|row| row.model.as_str())
            .collect();
        let split = check.model_override.and_then(|asked| {
            wefton_contracts::acp_live_facts::split_model_setting_choice(runtime, asked, &names)
        });
        let effort = check
            .effort_override
            .or_else(|| split.as_ref().map(|(_, effort)| effort.as_str()))
            .or(seat_filled_effort);
        let wire = match (split.as_ref(), check.model_override) {
            (Some((base, _)), _) => lookup(Some(base)),
            (None, Some(asked)) if Some(asked) != check.pin() => lookup(Some(asked)),
            _ => effective.or_else(|| lookup(model)),
        };
        let judged_model = check.model_override.or(wire.as_deref()).or(model);
        validate(judged_model, effort, check.model_origin())
            .map_err(|error| named_refusal(check.agent_id, &flags, model, effort, error))?;
        return Ok(Selection {
            availability: PinAvailability::Named,
            wire,
            effort: effort.map(str::to_owned),
        });
    }
    if check.pin().is_none() {
        use wefton_contracts::launch_answer::ModelOrigin;
        let model = route_default.and_then(|chosen| chosen.model.as_deref());
        let effort =
            seat_effort.or_else(|| route_default.and_then(|chosen| chosen.effort.as_deref()));
        // A route default is the system's stored recommendation: nobody
        // typed it, so a refusal says gone, never unknown.
        validate(model, effort, ModelOrigin::Stored)?;
        return Ok(Selection {
            availability,
            wire: lookup(model),
            effort: effort.map(str::to_owned),
        });
    }
    let (wire, effort) = match &availability {
        PinAvailability::GoneWithFollower {
            follower, effort, ..
        } => (lookup(Some(follower)), effort.clone()),
        PinAvailability::GoneWithoutFollower { .. } => (None, None),
        _ => {
            if availability == PinAvailability::Offered && check.retirement_hold().is_none() {
                use wefton_contracts::launch_answer::ModelOrigin;
                validate(effective.as_deref(), seat_effort, ModelOrigin::Stored)?;
            }
            (effective, seat_effort.map(str::to_owned))
        }
    };
    Ok(Selection {
        availability,
        wire,
        effort,
    })
}

pub(super) fn named_refusal(
    agent: &str,
    flags: &wefton_state_ports::stall_zero::ModelFlags,
    model: Option<&str>,
    effort: Option<&str>,
    mut error: WeftonError,
) -> WeftonError {
    error.message = format!(
        "Seat {agent} cannot run {} (model {}, effort {}). {}",
        flags.label(),
        model.unwrap_or("unset"),
        effort.unwrap_or("unset"),
        error.message,
    );
    error
}

pub(super) fn is_pair_refusal(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if matches!(
        reason.as_str(),
        "model_unknown" | "model_ambiguous" | "model_not_in_catalog"
            | "runtime_model_id_unconfirmed" | "effort_not_in_model"
            | "effort_not_supported" | "effort_required"
    ))
}

/// A refusal that says the asked model is not in the live list. The
/// refusal code stays as it is; only the reason words may differ, by
/// where the name comes from (see [`reword_unoffered_model`]).
fn is_unresolved_model_refusal(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if matches!(
        reason.as_str(),
        "model_unknown" | "model_not_in_catalog"
    ))
}

/// Whether the recorded catalog ever offered `asked` for this runtime.
/// An unreadable record proves no prior offer.
fn was_offered(services: &dyn ModelService, runtime: &str, asked: &str) -> bool {
    let stored = match services.stored_spawn_catalog() {
        Ok(rows) => rows,
        Err(_) => return false,
    };
    wefton_feature_ports::models::spawn_rows_offered(&stored, runtime, asked)
}

/// A refused name says unknown only when it was freshly typed and the
/// recorded catalog never held it (a typo). A stored name, and a typed
/// name the catalog once offered, say gone. The words come from the one
/// wording place; blank asks keep the blank refusal.
fn reword_unoffered_model(
    models: &dyn ModelService,
    runtime: &str,
    asked: Option<&str>,
    origin: wefton_contracts::launch_answer::ModelOrigin,
    mut error: WeftonError,
) -> WeftonError {
    let Some(asked) = asked.filter(|asked| !asked.trim().is_empty()) else {
        return error;
    };
    if !is_unresolved_model_refusal(&error) {
        return error;
    }
    error.message = wefton_contracts::launch_answer::reword_typed_unknown(
        &error.message,
        runtime,
        origin,
        was_offered(models, runtime, asked),
    );
    error
}

fn catalog_model<'a>(runtime: &str, rows: &'a [CatalogRow], model: &str) -> Option<&'a CatalogRow> {
    let namespace = wefton_contracts::launch_answer::preferred_namespace(rows, runtime);
    let find = |model: &str| {
        let wire = WireModelId::resolve(runtime, rows, Some(model));
        rows.iter().find(|row| {
            row.namespace == namespace
                && wire.as_deref() == Some(row.cli_id.as_deref().unwrap_or(&row.model))
        })
    };
    find(model).or_else(|| {
        // ACP can store a model-setting ID on the seat while listing the base
        // model and its levels separately. Availability is about the base.
        let names: Vec<_> = rows
            .iter()
            .filter(|row| row.namespace == namespace)
            .flat_map(|row| std::iter::once(row.model.as_str()).chain(row.cli_id.as_deref()))
            .collect();
        let (base, _) =
            wefton_contracts::acp_live_facts::split_model_setting_choice(runtime, model, &names)?;
        find(&base)
    })
}

/// A synced catalogue is open-ended about a signed model it has never
/// seen. A live inventory is complete, including models hidden from repairs.
#[allow(clippy::too_many_arguments)]
pub(super) fn decide_pin(
    runtime: &str,
    pin: &str,
    pinned_wire: &str,
    effort: Option<&str>,
    catalog: &wefton_feature_ports::models::SeatModelCatalog,
    stale: bool,
    live_ids: Option<&std::collections::BTreeSet<String>>,
    community: Option<&wefton_contracts::acp_live_facts::LiveManifest>,
    signed_follower: impl FnOnce() -> Option<String>,
    already_followed: impl FnOnce() -> bool,
) -> PinAvailability {
    use wefton_contracts::launch_answer::{launchable_efforts, preferred_namespace};
    let rows = &catalog.offered;
    let namespace = preferred_namespace(rows, runtime);
    let offered = |model: &str| catalog_model(runtime, rows, model);
    let withdrawn = |model: &str| catalog_model(runtime, &catalog.withdrawn, model).is_some();
    if stale || live_ids.is_some_and(|ids| ids.is_empty()) {
        return PinAvailability::Unknown;
    }
    if live_ids.map_or_else(
        || offered(pinned_wire).or_else(|| offered(pin)).is_some(),
        |ids| ids.contains(pinned_wire),
    ) {
        return PinAvailability::Offered;
    }
    let pin_withdrawn = withdrawn(pinned_wire) || withdrawn(pin);
    if live_ids.is_none()
        && !pin_withdrawn
        && (!rows.iter().any(|row| row.namespace == namespace) || already_followed())
    {
        return PinAvailability::Unknown;
    }
    let levels = |model: &str, row: Option<&CatalogRow>| {
        let os = wefton_contracts::acp_manifest_facts::TARGET_OS;
        let input = wefton_contracts::acp_live_facts::acp_input_for(
            os,
            runtime,
            community,
            rows,
            Some(model),
        );
        launchable_efforts(runtime, os, row.map_or(&[][..], |row| &row.efforts), &input)
    };
    if let Some(follower) = signed_follower()
        && follower != pin
        && follower != pinned_wire
        && live_ids.map_or_else(
            || offered(&follower).is_some() || !withdrawn(&follower),
            |ids| ids.contains(&follower),
        )
    {
        return PinAvailability::GoneWithFollower {
            pin: pin.into(),
            effort: nearest_effort(effort, &levels(&follower, offered(&follower))),
            follower,
        };
    }
    let repair = rows
        .iter()
        .filter(|row| row.namespace == namespace && row.model != "runtime-default")
        .map(|row| {
            let model = row.cli_id.as_ref().unwrap_or(&row.model);
            (
                model.clone(),
                nearest_effort(effort, &levels(model, Some(row))),
            )
        })
        .min_by_key(|(_, next)| effort != next.as_deref());
    PinAvailability::GoneWithoutFollower {
        pin: pin.into(),
        repair,
    }
}

fn nearest_effort(current: Option<&str>, offered: &[String]) -> Option<String> {
    let current = current?;
    if let Some(level) = offered.iter().find(|level| *level == current) {
        return Some(level.clone());
    }
    let rank = |level: &str| {
        [
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ]
        .iter()
        .position(|value| *value == level)
    };
    let current = rank(current)?;
    offered
        .iter()
        .filter_map(|level| rank(level).map(|rank| (rank, level)))
        .min_by_key(|(rank, _)| (*rank > current, rank.abs_diff(current)))
        .map(|(_, level)| level.clone())
}

/// A pin decision settles model availability. The runtime's role policy
/// still applies to a turn that can use either the pin or its follower.
pub(super) fn require_runtime_role(check: &SeatStartCheck<'_>) -> Result<(), WeftonError> {
    use wefton_contracts::acp_manifest_facts::TARGET_OS;
    use wefton_contracts::runtime_roles::RuntimeRoleTable;
    if check.pin().is_some() && RuntimeRoleTable::shipped().has_role_file(check.runtime()) {
        wefton_contracts::launch_answer::check_role(check.runtime(), &check.role(), TARGET_OS)
            .map_err(|refusal| {
                let mut error = invalid(refusal.reason);
                error.message = refusal.message;
                error
            })?;
    }
    Ok(())
}

fn catalog_rows(models: &dyn ModelService, runtime: &str) -> Result<Vec<CatalogRow>, WeftonError> {
    Ok(models.seat_model_catalog(runtime)?.offered)
}

pub(super) fn resolve_turn_model(
    models: &dyn ModelService,
    runtime: &str,
    model: Option<&str>,
) -> Option<WireModelId> {
    WireModelId::resolve(
        runtime,
        &catalog_rows(models, runtime).unwrap_or_default(),
        model,
    )
}

/// A community manifest's choice-relevant shape, read like any other
/// data-dir file, relative to the bound root. `None` when unreadable:
/// the turn's own start decides.
pub(super) fn community_live_manifest(
    state: &dyn wefton_state_ports::store::StatePorts,
    slug: &str,
) -> Option<wefton_contracts::acp_live_facts::LiveManifest> {
    if !wefton_foundation::core_path_key::is_single_normal_component(slug) {
        return None;
    }
    let root = state.filesystem().bound_data_root().ok()?;
    let text = super::research_report::boundary(state.filesystem(), &root)
        .ok()
        .and_then(|bound| {
            bound
                .read_bounded(
                    std::path::Path::new(&format!("runtimes/community/{slug}.json")),
                    262_144,
                )
                .ok()
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())?;
    let doc: serde_json::Value = serde_json::from_str(&text).ok()?;
    wefton_contracts::acp_live_facts::LiveManifest::from_manifest_json(&doc)
}

/// The turn and the dispatcher check the same launch facts.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn validate(
    models: &dyn ModelService,
    state: Option<&dyn wefton_state_ports::store::StatePorts>,
    runtime: &str,
    agent: &str,
    role: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    validate_as(
        models,
        state,
        runtime,
        agent,
        role,
        model,
        effort,
        wefton_contracts::launch_answer::ModelOrigin::Stored,
    )
}

/// [`validate`] for a name typed on the command: only a name the
/// recorded catalog never held says unknown.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn validate_as(
    models: &dyn ModelService,
    state: Option<&dyn wefton_state_ports::store::StatePorts>,
    runtime: &str,
    agent: &str,
    role: &str,
    model: Option<&str>,
    effort: Option<&str>,
    origin: wefton_contracts::launch_answer::ModelOrigin,
) -> Result<Option<String>, WeftonError> {
    validate_rows(
        models,
        state,
        runtime,
        agent,
        role,
        model,
        effort,
        &catalog_rows(models, runtime).unwrap_or_default(),
        origin,
    )
    .map(|()| None)
}

#[allow(clippy::too_many_arguments)]
fn validate_rows(
    models: &dyn ModelService,
    state: Option<&dyn wefton_state_ports::store::StatePorts>,
    runtime: &str,
    agent: &str,
    role: &str,
    model: Option<&str>,
    effort: Option<&str>,
    rows: &[CatalogRow],
    origin: wefton_contracts::launch_answer::ModelOrigin,
) -> Result<(), WeftonError> {
    use wefton_contracts::launch_answer::{MachineFacts, StartAnswer, StartQuery};
    if model.is_none() && effort.is_none() {
        return Ok(());
    }
    let os = wefton_contracts::acp_manifest_facts::TARGET_OS;
    // The turn judges the same facts the spawn judged: the manifest in
    // force with the stored probe levels for this model, from the one
    // builder. A probed level accepted at spawn is accepted here too.
    let community = runtime
        .strip_prefix("unverified.")
        .and_then(|slug| state.and_then(|state| community_live_manifest(state, slug)));
    let query = StartQuery {
        runtime,
        role,
        os,
        model,
        effort,
        network: None,
        machine: MachineFacts::default(),
        catalog: rows,
        acp: wefton_contracts::acp_live_facts::acp_input_for(
            os,
            runtime,
            community.as_ref(),
            rows,
            model,
        ),
        agent: Some(agent),
    };
    match wefton_contracts::launch_answer::answer_dated(&query, &|| models.catalog_is_old()) {
        StartAnswer::Launch(_) => Ok(()),
        // Said by the start itself, after the holds: the check of a turn
        // never stops one for an effort nothing lists.
        StartAnswer::Refused(refusal)
            if refusal.reason == "effort_required"
                && !wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime) =>
        {
            Ok(())
        }
        StartAnswer::Refused(refusal) => {
            let mut error = invalid(refusal.reason);
            error.message = refusal.message;
            if let Some(repair) = refusal.repair {
                error.message = format!(
                    "{}. Repair: {repair} / 模型選擇已失效。修正：{repair}",
                    error.message
                );
            }
            Err(reword_unoffered_model(
                models, runtime, model, origin, error,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::models::{
        CatalogEntry, RoutePolicy, SpawnCatalogEntry, SpawnModelPolicy, SyncRequest,
    };

    #[test]
    fn model_check_follower_effort_uses_the_nearest_lower_before_the_higher() {
        for (requested, offered, expected) in [
            (
                Some("high"),
                &["xhigh", "low", "medium"][..],
                Some("medium"),
            ),
            (Some("high"), &["max", "xhigh"][..], Some("xhigh")),
            (Some("high"), &["low", "high"][..], Some("high")),
            (Some("high"), &[][..], None),
            (None, &["low"][..], None),
        ] {
            let offered: Vec<_> = offered.iter().map(|level| (*level).to_owned()).collect();
            assert_eq!(nearest_effort(requested, &offered).as_deref(), expected);
        }
    }

    /// Catalog as real sync writes it for codex: cli is the last plugin-id
    /// segment, model is the spaced label, cli_id is the slug.
    struct SyncedCodex;
    impl ModelService for SyncedCodex {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(vec![CatalogEntry {
                id: "gpt 6 luna".into(),
                runtime: "codex".into(),
                efforts: vec!["high".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            }])
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(SpawnModelPolicy {
                catalog: vec![SpawnCatalogEntry {
                    model: "gpt 6 luna".into(),
                    runtime: "codex".into(),
                    cli_id: Some("gpt-6-luna".into()),
                    efforts: vec!["high".into()],
                    tier: None,
                }],
                assignments: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    /// Catalog as sync writes it after a Copilot probe: the live
    /// levels replace the profile's names.
    struct ProbedCopilot;
    impl ModelService for ProbedCopilot {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(vec![CatalogEntry {
                id: "m".into(),
                runtime: "copilot".into(),
                efforts: vec!["turbo".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            }])
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(SpawnModelPolicy {
                catalog: vec![SpawnCatalogEntry {
                    model: "m".into(),
                    runtime: "copilot".into(),
                    cli_id: Some("m".into()),
                    efforts: vec!["turbo".into()],
                    tier: None,
                }],
                assignments: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    /// A probed level accepted at spawn reaches the turn: the preflight
    /// judges the stored live levels, not the profile's built-in names.
    #[test]
    fn probed_effort_reaches_the_turn() {
        let result = validate(
            &ProbedCopilot,
            None,
            "github.copilot",
            "agent_t",
            "worker",
            Some("m"),
            Some("turbo"),
        );
        if cfg!(windows) {
            let error = result.expect_err("Copilot worker is not admitted on Windows");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_role_unconfirmed".into()))
            );
        } else {
            assert!(
                result.is_ok(),
                "stored level rejected at turn preflight: {result:?}"
            );
        }
    }

    #[test]
    fn d29_synced_label_and_cli_id_pass_session_catalog() {
        let models = SyncedCodex;
        for surface in ["gpt 6 luna", "gpt-6-luna"] {
            assert_eq!(
                validate(
                    &models,
                    None,
                    "openai.codex",
                    "agent_t",
                    "worker",
                    Some(surface),
                    Some("high"),
                ),
                Ok(None),
                "{surface} must pass the session catalog check"
            );
        }
        let unknown = validate(
            &models,
            None,
            "openai.codex",
            "agent_t",
            "worker",
            Some("gpt-9-other"),
            None,
        )
        .unwrap_err();
        assert_eq!(
            unknown.details.get("reason"),
            Some(&JsonValue::String("model_unknown".into()))
        );
    }

    /// One start function: a withdrawn model refuses with the exact
    /// command that repairs the agent, so the refusal tells the leader
    /// what to run.
    #[test]
    fn withdrawn_model_names_the_repair_command() {
        let models = SyncedCodex;
        let unknown = validate(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("gpt-9-other"),
            None,
        )
        .unwrap_err();
        assert!(
            unknown
                .message
                .contains("wefton agent set-model agent_w --model 'gpt 6 luna' --effort high"),
            "repair command missing: {}",
            unknown.message
        );
    }

    /// Catalog as real sync writes it for codex: model is the spaced label,
    /// cli_id is the slug. The live rows can be changed between checks (a
    /// model offered, then removed); the recorded rows stay as written.
    struct LiveStoredCodex {
        live: std::sync::Mutex<Vec<SpawnCatalogEntry>>,
        stored: Vec<SpawnCatalogEntry>,
    }

    impl LiveStoredCodex {
        fn row(model: &str, cli_id: &str) -> SpawnCatalogEntry {
            SpawnCatalogEntry {
                model: model.into(),
                runtime: "codex".into(),
                cli_id: Some(cli_id.into()),
                efforts: vec!["high".into()],
                tier: None,
            }
        }

        fn luna() -> SpawnCatalogEntry {
            Self::row("gpt 6 luna", "gpt-6-luna")
        }

        fn retired() -> SpawnCatalogEntry {
            Self::row("gpt-5-retired", "gpt-5-retired")
        }

        fn live_rows(&self) -> Vec<SpawnCatalogEntry> {
            self.live.lock().unwrap().clone()
        }
    }

    impl ModelService for LiveStoredCodex {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(self
                .live_rows()
                .into_iter()
                .map(|row| CatalogEntry {
                    id: row.model,
                    runtime: row.runtime,
                    efforts: row.efforts,
                    cost_tier: wefton_feature_ports::models::CostTier::Unknown,
                })
                .collect())
        }
        fn stored_spawn_catalog(&self) -> Result<Vec<SpawnCatalogEntry>, WeftonError> {
            Ok(self.stored.clone())
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(SpawnModelPolicy {
                catalog: self.live_rows(),
                assignments: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    #[track_caller]
    fn assert_unresolved_reason(error: &wefton_foundation::core_error::WeftonError) {
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("model_unknown".into())),
            "the refusal code stays: {}",
            error.message
        );
    }

    #[track_caller]
    fn assert_unknown_names_asked(error: &wefton_foundation::core_error::WeftonError, asked: &str) {
        assert_unresolved_reason(error);
        assert!(
            error.message.contains("unknown"),
            "a typo must say unknown: {}",
            error.message
        );
        assert!(
            error.message.contains(asked),
            "the reason names the asked model: {}",
            error.message
        );
        assert!(
            !error.message.contains("gone from the"),
            "a typo must not say gone from the list: {}",
            error.message
        );
        assert!(
            error.message.contains("wefton agent set-model"),
            "the repair command stays: {}",
            error.message
        );
    }

    #[track_caller]
    fn assert_gone_names_asked(error: &wefton_foundation::core_error::WeftonError, asked: &str) {
        assert_unresolved_reason(error);
        assert!(
            error.message.contains("gone from the"),
            "a dropped model still says gone from the list: {}",
            error.message
        );
        assert!(
            error.message.contains(asked),
            "the reason names the asked model: {}",
            error.message
        );
        assert!(
            error.message.contains("wefton agent set-model"),
            "the repair command stays: {}",
            error.message
        );
    }

    /// A name typed for this check that no catalog ever held is unknown (a
    /// typo): the refusal says so and hints at the spelling, never that
    /// it is gone from the list. The refusal code and the repair command
    /// are unchanged.
    #[test]
    fn typed_never_existing_model_says_unknown() {
        use wefton_contracts::launch_answer::ModelOrigin;
        let models = SyncedCodex;
        let refused = validate_as(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("gpt-9-never-existed"),
            None,
            ModelOrigin::Typed,
        )
        .unwrap_err();
        assert_unknown_names_asked(&refused, "gpt-9-never-existed");
    }

    /// A seat-stored name stands in the seat's own record: it was accepted
    /// when the seat was hired, so when the live list no longer offers it
    /// the check says gone, whatever the recorded catalog still holds.
    #[test]
    fn stored_never_recorded_model_says_gone() {
        let models = LiveStoredCodex {
            live: std::sync::Mutex::new(vec![LiveStoredCodex::luna()]),
            stored: vec![LiveStoredCodex::luna()],
        };
        let refused = validate(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("gpt-9-never-existed"),
            None,
        )
        .unwrap_err();
        assert_gone_names_asked(&refused, "gpt-9-never-existed");
    }

    /// A model the fixture offers, validates, then removes was genuinely
    /// dropped: naming it with an explicit ask still says gone, because
    /// the record once offered it. Only a typed name the record never
    /// held says unknown.
    #[test]
    fn offered_then_removed_model_selected_with_override_says_gone() {
        use wefton_contracts::launch_answer::ModelOrigin;
        let models = LiveStoredCodex {
            live: std::sync::Mutex::new(vec![LiveStoredCodex::luna(), LiveStoredCodex::retired()]),
            stored: vec![LiveStoredCodex::luna(), LiveStoredCodex::retired()],
        };
        assert_eq!(
            validate(
                &models,
                None,
                "openai.codex",
                "agent_w",
                "worker",
                Some("gpt-5-retired"),
                Some("high"),
            ),
            Ok(None),
            "the retired model validates while offered"
        );
        // The vendor drops the model from the live list; the record stays.
        models
            .live
            .lock()
            .unwrap()
            .retain(|row| row.model != "gpt-5-retired");
        let refused = validate_as(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("gpt-5-retired"),
            None,
            ModelOrigin::Typed,
        )
        .unwrap_err();
        assert_gone_names_asked(&refused, "gpt-5-retired");
    }

    /// A seat-stored model the fixture offers, validates, then removes was
    /// genuinely dropped: the stored seat still says gone from the list.
    #[test]
    fn dropped_stored_model_still_says_gone_from_the_list() {
        let models = LiveStoredCodex {
            live: std::sync::Mutex::new(vec![LiveStoredCodex::luna(), LiveStoredCodex::retired()]),
            stored: vec![LiveStoredCodex::luna(), LiveStoredCodex::retired()],
        };
        assert_eq!(
            validate(
                &models,
                None,
                "openai.codex",
                "agent_w",
                "worker",
                Some("gpt-5-retired"),
                Some("high"),
            ),
            Ok(None),
            "the stored model validates while offered"
        );
        models
            .live
            .lock()
            .unwrap()
            .retain(|row| row.model != "gpt-5-retired");
        let refused = validate(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("gpt-5-retired"),
            None,
        )
        .unwrap_err();
        assert_gone_names_asked(&refused, "gpt-5-retired");
    }

    /// A blank asked model must not be blank, never gone from the list.
    #[test]
    fn blank_asked_model_says_blank() {
        let models = SyncedCodex;
        let refused = validate(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("   "),
            None,
        )
        .unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("model_not_in_catalog".into())),
            "the refusal code stays: {}",
            refused.message
        );
        assert!(
            refused.message.contains("must not be blank"),
            "a blank model says blank: {}",
            refused.message
        );
        assert!(
            !refused.message.contains("gone from the"),
            "a blank model must not say gone from the list: {}",
            refused.message
        );
    }

    /// Catalog with several rows sharing beginnings, for the offered
    /// order of a withdrawn seat id.
    struct WithdrawnCopilot;
    impl WithdrawnCopilot {
        fn rows() -> Vec<SpawnCatalogEntry> {
            ["old-model-x", "old-other", "zzz"]
                .into_iter()
                .map(|id| SpawnCatalogEntry {
                    model: id.into(),
                    runtime: "copilot".into(),
                    cli_id: Some(id.into()),
                    efforts: vec!["high".into()],
                    tier: None,
                })
                .collect()
        }
    }
    impl ModelService for WithdrawnCopilot {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(Self::rows()
                .into_iter()
                .map(|row| CatalogEntry {
                    id: row.model,
                    runtime: row.runtime,
                    efforts: row.efforts,
                    cost_tier: wefton_feature_ports::models::CostTier::Unknown,
                })
                .collect())
        }
        /// The record still holds the withdrawn id: it was offered and
        /// dropped, so the refusal says gone, not unknown.
        fn stored_spawn_catalog(&self) -> Result<Vec<SpawnCatalogEntry>, WeftonError> {
            let mut rows = Self::rows();
            rows.push(SpawnCatalogEntry {
                model: "old-model-gone".into(),
                runtime: "copilot".into(),
                cli_id: Some("old-model-gone".into()),
                efforts: vec!["high".into()],
                tier: None,
            });
            Ok(rows)
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(SpawnModelPolicy {
                catalog: Self::rows(),
                assignments: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    /// A seat whose id left the vendor's list: the turn refuses with
    /// one sentence for the leader (the id is gone, the offered ids,
    /// the repair that works as printed). `run_host_impl` judges the
    /// seat-filled request with this same check after the fill, before
    /// the resource opens and before records are written; the check
    /// itself only reads, so nothing is written first.
    #[test]
    fn seat_with_a_withdrawn_id_is_refused_before_anything_is_written() {
        let models = WithdrawnCopilot;
        if cfg!(windows) {
            for model in ["old-model-x", "old-model-gone"] {
                let error = validate(
                    &models,
                    None,
                    "github.copilot",
                    "seat-9",
                    "worker",
                    Some(model),
                    None,
                )
                .expect_err("Copilot worker is not admitted on Windows");
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String("runtime_role_unconfirmed".into()))
                );
            }
            return;
        }
        // A listed id turns.
        assert_eq!(
            validate(
                &models,
                None,
                "github.copilot",
                "seat-9",
                "worker",
                Some("old-model-x"),
                Some("high"),
            ),
            Ok(None)
        );
        // A withdrawn id refuses with the sentence.
        let refused = validate(
            &models,
            None,
            "github.copilot",
            "seat-9",
            "worker",
            Some("old-model-gone"),
            None,
        )
        .unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("model_unknown".into()))
        );
        assert!(
            refused.message.contains(
                "model old-model-gone is gone from the github.copilot list; offered now: old-model-x, old-other, zzz"
            ),
            "one sentence names the gone id and the offered ids: {}",
            refused.message
        );
        assert!(
            refused
                .message
                .contains("wefton agent set-model seat-9 --model "),
            "repair command missing: {}",
            refused.message
        );
    }

    /// One start function: a refused effort names the offered one.
    #[test]
    fn refused_effort_names_the_offered_effort() {
        let models = SyncedCodex;
        let refused = validate(
            &models,
            None,
            "openai.codex",
            "agent_w",
            "worker",
            Some("gpt 6 luna"),
            Some("ultra"),
        )
        .unwrap_err();
        // One function, one reason: the launch and spawn share
        // `effort_not_in_model`.
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("effort_not_in_model".into()))
        );
        assert!(
            refused
                .message
                .contains("wefton agent set-model agent_w --effort high"),
            "repair command missing: {}",
            refused.message
        );
    }
    /// Distinct catalog models whose ids collapse under normalization
    /// (`gpt-6` vs `gpt6`): exact selections must not be ambiguous.
    struct DistinctCodex;
    impl DistinctCodex {
        fn rows() -> Vec<SpawnCatalogEntry> {
            vec![
                SpawnCatalogEntry {
                    model: "gpt-6".into(),
                    runtime: "codex".into(),
                    cli_id: Some("gpt-6".into()),
                    efforts: vec!["high".into()],
                    tier: None,
                },
                SpawnCatalogEntry {
                    model: "gpt6".into(),
                    runtime: "codex".into(),
                    cli_id: Some("gpt6".into()),
                    efforts: vec!["high".into()],
                    tier: None,
                },
            ]
        }
    }
    impl ModelService for DistinctCodex {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(Self::rows()
                .into_iter()
                .map(|row| CatalogEntry {
                    id: row.model,
                    runtime: row.runtime,
                    efforts: row.efforts,
                    cost_tier: wefton_feature_ports::models::CostTier::Unknown,
                })
                .collect())
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(SpawnModelPolicy {
                catalog: Self::rows(),
                assignments: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    #[test]
    fn d29_r2_distinct_ids_sharing_normalized_key_pass_exactly() {
        let models = DistinctCodex;
        for surface in ["gpt-6", "gpt6"] {
            assert_eq!(
                validate(
                    &models,
                    None,
                    "openai.codex",
                    "agent_t",
                    "worker",
                    Some(surface),
                    Some("high"),
                ),
                Ok(None),
                "exact selection {surface} must not be ambiguous"
            );
        }
        // No exact row for this surface: normalized fallback hits both.
        let ambiguous = validate(
            &models,
            None,
            "openai.codex",
            "agent_t",
            "worker",
            Some("GPT6"),
            None,
        )
        .unwrap_err();
        assert_eq!(
            ambiguous.details.get("reason"),
            Some(&JsonValue::String("model_ambiguous".into()))
        );
    }

    struct SingleRow;
    impl ModelService for SingleRow {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            // One function: the fixture asks a runtime the role
            // records know, as sync writes it.
            Ok(vec![CatalogEntry {
                id: "m1".into(),
                runtime: "codex".into(),
                efforts: vec!["high".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            }])
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "no spawn policy".into(),
                details: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    #[test]
    fn explicit_model_and_effort_must_match_runtime_catalog() {
        let models = SingleRow;
        assert_eq!(
            validate(
                &models,
                None,
                "openai.codex",
                "agent_t",
                "worker",
                Some("m1"),
                Some("high"),
            ),
            Ok(None)
        );
        let unknown = validate(
            &models,
            None,
            "openai.codex",
            "agent_t",
            "worker",
            Some("missing"),
            None,
        )
        .unwrap_err();
        assert_eq!(
            unknown.details.get("reason"),
            Some(&JsonValue::String("model_unknown".into()))
        );
        // No list and no role file for that runtime: not known is not no.
        assert!(
            validate(
                &models,
                None,
                "other",
                "agent_t",
                "worker",
                Some("m1"),
                None,
            )
            .is_ok()
        );
        assert!(
            validate(
                &models,
                None,
                "openai.codex",
                "agent_t",
                "worker",
                Some("m1"),
                Some("low"),
            )
            .is_err()
        );
    }

    /// Catalog as sync writes it for agy: model is the display label,
    /// cli_id is the program id the launch passes to `--model`.
    struct SyncedAgy;
    impl ModelService for SyncedAgy {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(vec![CatalogEntry {
                id: "gemini neon".into(),
                runtime: "google.agy".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            }])
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(SpawnModelPolicy {
                catalog: vec![SpawnCatalogEntry {
                    model: "gemini neon".into(),
                    runtime: "google.agy".into(),
                    cli_id: Some("gemini-4-neon".into()),
                    efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    tier: None,
                }],
                assignments: Default::default(),
            })
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            unreachable!()
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            unreachable!()
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            unreachable!()
        }
        fn sync(
            &self,
            _request: &SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            unreachable!()
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            unreachable!()
        }
    }

    /// One start function: the turn-start check takes an agy label
    /// with every offered level. It judges only; the label-to-id step
    /// runs once, later, when the launch is built (the one resolver).
    #[test]
    fn agy_label_turns_under_its_program_id() {
        if cfg!(windows) {
            let error = validate(
                &SyncedAgy,
                None,
                "google.agy",
                "agent_t",
                "worker",
                Some("gemini neon"),
                Some("low"),
            )
            .unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_launch_unsupported".into()))
            );
            return;
        }
        let models = SyncedAgy;
        for level in ["low", "medium", "high", "xhigh"] {
            assert_eq!(
                validate(
                    &models,
                    None,
                    "google.agy",
                    "agent_t",
                    "worker",
                    Some("gemini neon"),
                    Some(level),
                ),
                Ok(None),
                "level {level} passes the check; the launch resolves the id"
            );
        }
        let refused = validate(
            &models,
            None,
            "google.agy",
            "agent_t",
            "worker",
            Some("gemini neon"),
            Some("turbo"),
        )
        .unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("effort_not_in_model".into()))
        );
        assert!(
            refused
                .message
                .contains("valid efforts: low, medium, high, xhigh"),
            "{}",
            refused.message
        );
    }

    /// A no-pin fault shape: the check judges only,
    /// so the production order for `session run --agent` without flags
    /// (preflight, then the seat fill) reaches the one resolver with
    /// the seat's stored label, and the command line takes only what
    /// the resolver made. The full start-path proof runs each path
    /// against a stand-in program (`nopin_r2_start_paths`).
    #[test]
    fn brk_seat_stored_agy_label_reaches_the_program_as_its_id() {
        if cfg!(windows) {
            let error = validate(
                &SyncedAgy,
                None,
                "google.agy",
                "agent_t",
                "worker",
                Some("gemini neon"),
                Some("low"),
            )
            .unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_launch_unsupported".into()))
            );
            return;
        }
        use wefton_contracts::launch_answer::CatalogRow;
        use wefton_contracts::wire_model::WireModelId;
        let models = SyncedAgy;
        // Control: an explicitly named label passes the check.
        assert_eq!(
            validate(
                &models,
                None,
                "google.agy",
                "agent_t",
                "worker",
                Some("gemini neon"),
                Some("low"),
            ),
            Ok(None),
            "explicit labels pass; the launch resolves the id"
        );
        // Production order for `session run --agent` without flags:
        // preflight first (nothing asked -> None), seat fill second.
        let canonical: Option<String> =
            validate(&models, None, "google.agy", "agent_t", "worker", None, None)
                .expect("unasked validates");
        let seat_filled: Option<String> = Some("gemini neon".to_owned());
        let launched = canonical.or(seat_filled);
        // The one resolver translates the seat-filled label; the argv
        // takes only the resolved id.
        let policy = models.spawn_model_policy().expect("policy");
        let catalog: Vec<CatalogRow> = policy
            .catalog
            .into_iter()
            .map(|row| CatalogRow {
                model: row.model,
                cli_id: row.cli_id,
                efforts: row.efforts,
                namespace: row.runtime,
            })
            .collect();
        let id = WireModelId::resolve("google.agy", &catalog, launched.as_deref());
        let argv = wefton_transports::antigravity::argv_for(id.as_ref(), Some("low"));
        let at = argv
            .iter()
            .position(|arg| arg == "--model")
            .expect("--model");
        assert_eq!(
            argv[at + 1],
            "gemini-4-neon",
            "a seat turn passes the program id, not the display label"
        );
    }

    /// Every way a turn starts, with a display label in the seat: the
    /// seat-filled value reaches the one resolver (production order in
    /// `run_host_impl`: preflight, seat fill, resolve), and a real
    /// stand-in program receives the program's own id in its argument
    /// list. One case per start path, for each runtime with labels.
    #[cfg(target_os = "linux")]
    fn start_path_shapes() -> Vec<(&'static str, Option<&'static str>, &'static str)> {
        vec![
            // (path, request model, seat modelId)
            ("session_run_without_flags", None, "gemini neon"),
            (
                "session_run_with_model_flag",
                Some("gemini neon"),
                "gemini neon",
            ),
            ("ask", None, "gemini neon"),
            ("review", None, "gemini neon"),
            ("dispatch", None, "gemini neon"),
            (
                "steer_keeps_the_resolved_id",
                Some("gemini-4-neon"),
                "gemini neon",
            ),
            ("legacy_message", None, "gemini neon"),
            ("retry_from_saved_row", Some("gemini neon"), "gemini neon"),
        ]
    }

    #[cfg(target_os = "linux")]
    fn run_stub_with(argv: &[String]) -> Vec<String> {
        let dir = wefton_testkit::TempDir::new("nopin-r2-stub");
        let stub = dir.as_ref().join("stub");
        wefton_testkit::exec_fixture::write_executable(
            &stub,
            b"#!/bin/sh\nprintf '%s\\n' \"$@\"\n",
            0o700,
        )
        .unwrap();
        let out = wefton_testkit::command_from(&stub)
            .args(argv)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn every_start_path_passes_the_program_id_to_the_stub() {
        let models = SyncedAgy;
        for (path, request_model, seat) in start_path_shapes() {
            // Production order: preflight judges the asked pair, the
            // seat fills what the request leaves unnamed, the one
            // resolver translates the effective value.
            validate(
                &models,
                None,
                "google.agy",
                "agent_t",
                "worker",
                request_model,
                None,
            )
            .expect("the asked pair passes the check");
            let filled = request_model.map(str::to_owned).or(Some(seat.to_owned()));
            let id = resolve_turn_model(&models, "google.agy", filled.as_deref());
            let argv = wefton_transports::antigravity::argv_for(id.as_ref(), Some("low"));
            let received = run_stub_with(&argv);
            let at = received
                .iter()
                .position(|arg| arg == "--model")
                .expect("--model");
            assert_eq!(
                received[at + 1],
                "gemini-4-neon",
                "{path}: the stub receives the program id, not the label"
            );
            assert!(
                !received.iter().any(|arg| arg == "gemini neon"),
                "{path}: no display label reaches the program: {received:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn every_start_path_resolves_the_codex_slug_for_rpc() {
        // Codex takes no `--model` argv (its model travels over the
        // app-server RPC): the typed boundary the RPC layer compares
        // (`session_rpc` binding check) carries the slug.
        let models = SyncedCodex;
        for (path, request_model, _) in start_path_shapes() {
            let seat = if request_model == Some("gemini-4-neon") {
                "gpt-6-luna"
            } else {
                "gpt 6 luna"
            };
            let asked = match request_model {
                Some("gemini neon") => Some("gpt 6 luna"),
                Some("gemini-4-neon") => Some("gpt-6-luna"),
                _ => request_model,
            };
            validate(
                &models,
                None,
                "openai.codex",
                "agent_t",
                "worker",
                asked,
                asked.map(|_| "high"),
            )
            .expect("the asked pair passes the check");
            let filled = asked.map(str::to_owned).or(Some(seat.to_owned()));
            let id = resolve_turn_model(&models, "openai.codex", filled.as_deref());
            assert_eq!(
                id.as_deref(),
                Some("gpt-6-luna"),
                "{path}: the typed model is the slug, not the label"
            );
        }
    }
}
