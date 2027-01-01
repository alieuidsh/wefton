//! Which group of models a turn belongs to, decided in one place.
use super::*;
use wefton_contracts::runtime_list::aliases::canonical_runtime_id;

/// Levels the vendor's own list names for this catalogue row.
fn row_efforts(entry: &JsonValue) -> Vec<String> {
    let JsonValue::Object(fields) = entry else {
        return Vec::new();
    };
    match fields.get("efforts") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(value) if !value.is_empty() => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether `id` is this row, or this row plus a level the row itself lists.
fn row_covers(cli_id: &str, id: &str, efforts: &[String]) -> bool {
    if cli_id == id {
        return true;
    }
    let Some(suffix) = id
        .strip_prefix(cli_id)
        .and_then(|rest| rest.strip_prefix('-'))
    else {
        return false;
    };
    !suffix.is_empty()
        && efforts
            .iter()
            .any(|effort| effort.eq_ignore_ascii_case(suffix))
}

/// Whether the row folded variants into a family: it observed more
/// than one distinct id. A row that merely inherited session levels
/// without folding keeps its full name.
fn row_folded(entry: &JsonValue) -> bool {
    let JsonValue::Object(fields) = entry else {
        return false;
    };
    let Some(JsonValue::Array(ids)) = fields.get("raw_ids") else {
        return false;
    };
    let mut first: Option<&str> = None;
    for id in ids.iter() {
        let JsonValue::String(id) = id else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        match first {
            None => first = Some(id),
            Some(seen) if seen == id => {}
            Some(_) => return true,
        }
    }
    false
}

/// The family name a group list uses: drop a trailing `(Level)` only
/// when the row actually folded and that level is one this row's own
/// list names.
fn family_name(name: &str, efforts: &[String], folded: bool) -> String {
    let trimmed = name.trim();
    if folded
        && let Some(inner) = trimmed.strip_suffix(')')
        && let Some((base, paren)) = inner.rsplit_once('(')
        && efforts
            .iter()
            .any(|effort| effort.eq_ignore_ascii_case(paren.trim()))
        && !base.trim().is_empty()
    {
        return base.trim().to_owned();
    }
    name.to_owned()
}

fn shown_name(entry: &JsonValue) -> Option<String> {
    let name = text(entry, "model")?;
    let efforts = row_efforts(entry);
    Some(family_name(name, &efforts, row_folded(entry)))
}

/// The name the program's own list gives a model, where wefton keeps
/// it, within one catalogue list. An exact `cliId` match wins over a
/// prefix match; a level ending strips whenever the row's own list
/// names it for that row, regardless of `name == cli_id`.
fn listed_name_in(catalog: &[JsonValue], runtime: &str, id: &str) -> Option<String> {
    // Two programs may give different models one id.
    let own = |entry: &JsonValue| {
        text(entry, "cli")
            .filter(|name| !name.is_empty())
            .or_else(|| text(entry, "runtime"))
            .is_some_and(|cli| canonical_runtime_id(cli) == canonical_runtime_id(runtime))
    };
    if let Some(name) = catalog
        .iter()
        .filter(|entry| own(entry))
        .filter(|entry| text(entry, "cliId") == Some(id))
        .find_map(shown_name)
    {
        return Some(name);
    }
    catalog.iter().filter(|entry| own(entry)).find_map(|entry| {
        let cli_id = text(entry, "cliId")?;
        let efforts = row_efforts(entry);
        row_covers(cli_id, id, &efforts).then(|| shown_name(entry))?
    })
}

/// The name the program's own list gives a model, where wefton keeps it.
fn listed_name(owner: &PacingCompose, runtime: &str, model: &str) -> Option<String> {
    let id = model.rsplit(['/', ':']).next().unwrap_or(model);
    let policy = owner._state.store().get("model-policy", "policy").ok()??;
    let Some(JsonValue::Array(catalog)) = policy.fields.get("catalog") else {
        return None;
    };
    listed_name_in(catalog, runtime, id)
}

/// The listed name of a model, else its id.
pub(super) fn shown_model(
    owner: &PacingCompose,
    runtime: &str,
    model: Option<&str>,
) -> Option<String> {
    model.map(|model| listed_name(owner, runtime, model).unwrap_or_else(|| model.to_owned()))
}

/// What the groups of a reading are to compare a turn's model with: the name
/// the program lists it by, or its id. A model that no group names, or more
/// than one, belongs to none (the empty name, which nothing scoped matches).
pub(super) fn group_model(
    owner: &PacingCompose,
    snapshot: &UsageReadSnapshot,
    model: Option<&str>,
) -> Option<String> {
    let model = model?;
    if snapshot.binding.runtime_or_route_id == "openai.codex" {
        let catalog = wefton_feature_ports::launch_judge::pool_catalog(
            wefton_state_ports::store::RecordReader::Store(owner._state.store()),
        );
        return Some(wefton_contracts::model_ids::program_id(
            "openai.codex",
            &catalog,
            model,
        ));
    }
    let mut scopes: Vec<&wefton_contracts::usage_records::QuotaGroup> = Vec::new();
    let groups: Vec<_> = snapshot
        .readings
        .iter()
        .chain(&snapshot.last_good_readings)
        .map(|row| row.quota.group())
        .filter(|group| group.model_scope.is_some())
        .collect();
    if groups.is_empty() {
        return Some(model.to_owned());
    }
    let runtime = &snapshot.binding.runtime_or_route_id;
    let shown = shown_model(owner, runtime, Some(model)).unwrap_or_default();
    let seat = SeatPool::new(runtime, None, Some(&shown), None);
    for group in &groups {
        if seat.matches_quota_scope(&[], group.model_scope.as_deref())
            && !scopes
                .iter()
                .any(|seen| seen.model_scope == group.model_scope)
        {
            scopes.push(group);
        }
    }
    Some(if scopes.len() == 1 {
        shown
    } else {
        String::new()
    })
}

pub(super) fn reading_seat(
    owner: &PacingCompose,
    snapshot: &UsageReadSnapshot,
    seat: &SeatPool,
) -> SeatPool {
    let model = group_model(owner, snapshot, seat.model());
    SeatPool::new(seat.runtime(), seat.account(), model.as_deref(), None)
}

/// The models of this project's agents for `runtime` that no group names, or
/// more than one.
pub(in crate::pacing_compose) fn models_without_group(
    owner: &PacingCompose,
    project: &str,
    runtime: &str,
    snapshot: &UsageReadSnapshot,
) -> Vec<String> {
    let Ok(agents) = owner._services.list_agent_rows(project, None, None, false) else {
        return Vec::new();
    };
    let mut unknown: Vec<String> = agents
        .iter()
        .filter(|agent| {
            ["runtime", "runtimeId", "runtimePluginId"]
                .iter()
                .any(|key| text(agent, key) == Some(runtime))
        })
        .filter_map(|agent| text(agent, "modelId"))
        .filter(|model| group_model(owner, snapshot, Some(model)).as_deref() == Some(""))
        .map(wefton_usage_rules::answers::outside_text)
        .collect();
    unknown.sort();
    unknown.dedup();
    unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> JsonValue {
        JsonValue::String(text.into())
    }

    fn list(levels: &[&str]) -> JsonValue {
        JsonValue::Array(levels.iter().map(|level| value(level)).collect())
    }

    fn entry(cli: &str, model: &str, cli_id: &str, efforts: &[&str], raw: &[&str]) -> JsonValue {
        JsonValue::Object(
            [
                ("cli".into(), value(cli)),
                ("model".into(), value(model)),
                ("cliId".into(), value(cli_id)),
                ("efforts".into(), list(efforts)),
                ("raw_ids".into(), list(raw)),
            ]
            .into(),
        )
    }

    #[test]
    fn runtime_namespace_selects_its_own_quota_group() {
        let mut row = entry("", "Listed", "id", &["high"], &[]);
        let JsonValue::Object(fields) = &mut row else {
            unreachable!()
        };
        fields.insert("runtime".into(), value("google.agy"));
        let catalog = [row, entry("grok", "Other", "id", &["high"], &[])];
        assert_eq!(
            listed_name_in(&catalog, "agy", "id-high").as_deref(),
            Some("Listed")
        );
        assert_eq!(
            listed_name_in(&catalog, "xai.grok", "id").as_deref(),
            Some("Other")
        );
    }

    #[test]
    fn leveled_id_strips_through_a_row_named_by_its_id() {
        // Muse rows carry model == cli_id; the row's own list still
        // names ultra for that row, so the ending strips.
        let catalog = [entry(
            "muse",
            "muse-spark-1.3",
            "muse-spark-1.3",
            &["low", "high", "ultra"],
            &["muse-spark-1.3"],
        )];
        assert_eq!(
            listed_name_in(&catalog, "meta.muse", "muse-spark-1.3-ultra"),
            Some("muse-spark-1.3".to_string())
        );
        assert_eq!(
            listed_name_in(&catalog, "meta.muse", "muse-spark-1.3"),
            Some("muse-spark-1.3".to_string())
        );
        // An ending the row's list does not name stays put: no row
        // covers the id, so there is no listed name.
        assert_eq!(
            listed_name_in(&catalog, "meta.muse", "muse-spark-1.3-turbo"),
            None
        );
    }

    #[test]
    fn unfolded_row_with_session_levels_keeps_its_full_name() {
        // An unfolded `x-max` row that inherited the session levels
        // is not the family `x`.
        let catalog = [entry(
            "google.agy",
            "x (max)",
            "x-max",
            &["low", "medium", "high", "xhigh", "max"],
            &["x-max"],
        )];
        assert_eq!(
            listed_name_in(&catalog, "google.agy", "x-max"),
            Some("x (max)".to_string())
        );
    }

    #[test]
    fn folded_row_still_drops_a_listed_level_ending() {
        // The folded gate is not a never-strip gate: a row that
        // actually folded still drops a listed `(Level)` ending.
        assert_eq!(
            family_name("x (max)", &["max".to_string()], true),
            "x".to_string()
        );
        assert_eq!(
            family_name("x (max)", &["max".to_string()], false),
            "x (max)".to_string()
        );
        assert_eq!(
            family_name("orchestrator (neon)", &["low".to_string()], true),
            "orchestrator (neon)".to_string()
        );
    }

    #[test]
    fn exact_cli_id_wins_over_an_earlier_prefix_row() {
        // Grok's own program lists `grok-4.7-medium` as a model; the
        // `grok-4.7` prefix row must not shadow it.
        let catalog = [
            entry("grok", "Grok 4.7", "grok-4.7", &["medium"], &["grok-4.7"]),
            entry(
                "grok",
                "grok-4.7-medium",
                "grok-4.7-medium",
                &[],
                &["grok-4.7-medium"],
            ),
        ];
        assert_eq!(
            listed_name_in(&catalog, "xai.grok", "grok-4.7-medium"),
            Some("grok-4.7-medium".to_string())
        );
        assert_eq!(
            listed_name_in(&catalog, "xai.grok", "grok-4.7"),
            Some("Grok 4.7".to_string())
        );
    }
}
