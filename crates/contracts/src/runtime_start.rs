//! How a runtime's program is started, read from the one place it is written:
//! `assets/runtimes/runtime_records.json`.
//!
//! A record holds, per route, the arguments (with places such as `{model}`),
//! the switches for never asking and no self-update, the environment, and the
//! form of the output. No crate spells such a command line a second time.

use serde_json::Value;
use std::sync::OnceLock;

/// The records as shipped.
pub const RECORDS_JSON: &str = include_str!("../../../assets/runtimes/runtime_records.json");

pub(crate) fn records() -> &'static [Value] {
    static RECORDS: OnceLock<Value> = OnceLock::new();
    RECORDS
        .get_or_init(|| serde_json::from_str(RECORDS_JSON).expect("shipped records are JSON"))
        ["profiles"]
        .as_array()
        .expect("shipped runtime records have a profiles array")
}

/// The ids shipped with a runtime launch record.
pub fn runtime_ids() -> impl Iterator<Item = &'static str> {
    records()
        .iter()
        .filter_map(|row| row["runtime_id"].as_str())
}

/// The record of one runtime.
pub fn record(runtime: &str) -> Option<&'static Value> {
    unique_record(records(), runtime)
}

fn unique_record<'a>(rows: &'a [Value], runtime: &str) -> Option<&'a Value> {
    let mut matches = rows.iter().filter(|row| row["runtime_id"] == runtime);
    let row = matches.next()?;
    matches.next().is_none().then_some(row)
}

fn quota_pools(runtime: &str) -> Option<&'static Value> {
    static TABLE: OnceLock<Value> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            serde_json::from_str(include_str!("../../../assets/usage/model_pools.json"))
                .expect("shipped quota pools are JSON")
        })
        .get(runtime)
}

/// Antigravity's and other multi-pool programs' shipped model associations.
pub fn model_pools(runtime: &str) -> impl Iterator<Item = &'static Value> {
    quota_pools(runtime)
        .and_then(|row| row["model_pools"].as_array())
        .into_iter()
        .flatten()
        .take(32)
}

/// Subscription pools that bind multiple models of a runtime. A model
/// key is the program's own id after resolving any catalogue label.
pub fn quota_pool(runtime: &str, model: Option<&str>) -> Option<&'static str> {
    let row = quota_pools(runtime)?;
    if let Some(default) = row["default"].as_str() {
        return Some(default);
    }
    let model = model?;
    let mut pools = model_pools(runtime).filter_map(|row| {
        let pool = row["pool"].as_str()?;
        let models = row["models"].as_array()?;
        let matches = pool == model
            || models
                .iter()
                .take(128)
                .filter_map(Value::as_str)
                .any(|name| crate::usage_records::names_model(name, model));
        matches.then_some(pool)
    });
    let first = pools.next()?;
    pools.next().is_none().then_some(first)
}

pub fn quota_pool_names(runtime: &str) -> impl Iterator<Item = &'static str> {
    quota_pools(runtime)
        .and_then(|row| row["default"].as_str())
        .into_iter()
        .chain(model_pools(runtime).filter_map(|row| row["pool"].as_str()))
}

fn words(value: Option<&Value>) -> Vec<String> {
    let words = value.and_then(Value::as_array).into_iter().flatten();
    words.filter_map(Value::as_str).map(str::to_owned).collect()
}

/// The arguments of one route (`argv_template`, `question_argv_template`, …)
/// with their places still open; empty when the runtime has no such route.
pub fn argv(runtime: &str, route: &str) -> Vec<String> {
    words(record(runtime).and_then(|row| row.get(route)))
}

/// The arguments of the program inside the Linux sandbox.
pub fn linux_argv(runtime: &str) -> Vec<String> {
    let own = argv(runtime, "linux_argv_template");
    if own.is_empty() {
        argv(runtime, "argv_template")
    } else {
        own
    }
}

/// The arguments of the ACP server, as run outside a sandbox.
pub fn acp_argv(runtime: &str) -> Vec<String> {
    words(record(runtime).and_then(|row| row.pointer("/acp/launch/args")))
}

/// The environment that stops the program's own updates, on every route.
pub fn no_update_env(runtime: &str) -> Vec<(String, String)> {
    let env = record(runtime).and_then(|row| row["env_fixes"].as_object());
    env.into_iter()
        .flatten()
        .filter(|(key, _)| key.contains("UPDATE"))
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}

/// Fill the places of an argument list. A place without a value goes away
/// together with the flag before it.
pub fn fill(template: Vec<String>, values: &[(&str, Option<&str>)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(template.len());
    for word in template {
        match values.iter().find(|(place, _)| *place == word) {
            Some((_, Some(value))) => out.push((*value).to_owned()),
            Some((_, None)) => {
                out.pop();
            }
            None => out.push(word),
        }
    }
    out
}

/// The built-in ACP manifests, keyed by the id of their runtime record.
pub fn acp_profiles() -> &'static [Value] {
    static PROFILES: OnceLock<Vec<Value>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        records()
            .iter()
            .filter_map(|row| {
                let mut manifest = row.get("acp")?.clone();
                manifest["id"] = row["runtime_id"].clone();
                Some(manifest)
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_start_record_cannot_select_a_launch_by_order() {
        let grok = record("xai.grok").unwrap();
        let mut rows = records().to_vec();
        rows.push(grok.clone());
        assert!(unique_record(&rows, "xai.grok").is_none());
        assert_eq!(unique_record(&rows, "pi.pi"), record("pi.pi"));
    }

    #[test]
    fn a_place_without_a_value_takes_its_flag_along() {
        let template = || {
            ["run", "--model", "{model}", "--print"]
                .map(str::to_owned)
                .to_vec()
        };
        assert_eq!(
            fill(template(), &[("{model}", Some("m"))]),
            ["run", "--model", "m", "--print"]
        );
        assert_eq!(fill(template(), &[("{model}", None)]), ["run", "--print"]);
    }

    /// The mistake this record ends: a switch that stands on one route only.
    #[test]
    fn every_started_route_never_asks_and_never_updates_itself() {
        for (runtime, asks, updates) in [
            ("meta.muse", "--yolo", "MUSE_NO_AUTO_UPDATE"),
            ("google.agy", "--dangerously-skip-permissions", ""),
            ("xai.grok", "--always-approve", "GROK_DISABLE_AUTOUPDATER"),
            ("github.copilot", "--allow-all", "--no-auto-update"),
        ] {
            let row = record(runtime).unwrap();
            for route in [
                "argv_template",
                "linux_argv_template",
                "write_argv_template",
            ] {
                let argv = argv(runtime, route);
                // The Windows review of Muse reads only, so it says less.
                let reads = argv.iter().any(|word| word == "--disable-approval");
                assert!(
                    argv.is_empty() || reads || argv.iter().any(|w| w == asks),
                    "{runtime} {route}"
                );
            }
            if row["mode"] == "acp" || row["linux_mode"] == "acp" {
                let acp = row["acp"].to_string();
                assert!(acp.contains(asks) && acp.contains(updates), "{runtime} acp");
            } else {
                assert!(row["env_fixes"].to_string().contains(updates), "{runtime}");
            }
        }
    }
}
