use std::collections::{BTreeMap, BTreeSet};
use wefton_feature_ports::model_tuning::{TuningCell, TuningRole};
use wefton_foundation::core_error::{JsonNumber, JsonValue};

type Object = BTreeMap<String, JsonValue>;

pub(super) struct Trigger {
    pub(super) targets: Vec<TuningCell>,
    pub(super) reason: &'static str,
}

fn object<'a>(value: &'a JsonValue, keys: &[&str]) -> Result<&'a Object, ()> {
    match value {
        JsonValue::Object(map)
            if map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key)) =>
        {
            Ok(map)
        }
        _ => Err(()),
    }
}

fn number(value: &JsonValue) -> Result<u64, ()> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Ok(*n),
        JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).map_err(|_| ()),
        _ => Err(()),
    }
}

fn string(value: &JsonValue) -> Result<&str, ()> {
    match value {
        JsonValue::String(s) => Ok(s),
        _ => Err(()),
    }
}

fn array(value: &JsonValue) -> Result<&[JsonValue], ()> {
    match value {
        JsonValue::Array(values) => Ok(values),
        _ => Err(()),
    }
}

fn cells(value: &JsonValue) -> Result<Vec<TuningCell>, ()> {
    array(value)?
        .iter()
        .map(|value| {
            let o = object(value, &["role", "runtime_key", "model", "effort"])?;
            let role = match string(&o["role"])? {
                "worker" => TuningRole::Worker,
                "reviewer" => TuningRole::Reviewer,
                _ => return Err(()),
            };
            let effort = match &o["effort"] {
                JsonValue::Null => None,
                value => Some(string(value)?.to_string()),
            };
            Ok(TuningCell {
                role,
                runtime_key: string(&o["runtime_key"])?.to_string(),
                model: string(&o["model"])?.to_string(),
                effort,
            })
        })
        .collect()
}

pub(super) fn decode(value: Option<&JsonValue>) -> Result<Option<Trigger>, ()> {
    let Some(value) = value else {
        return Ok(None);
    };
    let o = object(
        value,
        &[
            "version",
            "window",
            "pass_percent",
            "fail_percent",
            "results",
            "down_targets",
            "up_targets",
            "settings_revision",
        ],
    )?;
    let version = u32::try_from(number(&o["version"])?).map_err(|_| ())?;
    let window = u32::try_from(number(&o["window"])?).map_err(|_| ())?;
    let pass = u32::try_from(number(&o["pass_percent"])?).map_err(|_| ())?;
    let fail = u32::try_from(number(&o["fail_percent"])?).map_err(|_| ())?;
    number(&o["settings_revision"])?;
    if version != 1
        || window == 0
        || !(1..=100).contains(&pass)
        || !(1..=100).contains(&fail)
        || pass + fail <= 100
    {
        return Err(());
    }
    let down = cells(&o["down_targets"])?;
    let up = cells(&o["up_targets"])?;
    let results = array(&o["results"])?;
    if u64::try_from(results.len()).map_err(|_| ())? > u64::from(window) {
        return Err(());
    }
    let mut ids = BTreeSet::new();
    let mut passes = 0_u64;
    let mut failures = 0_u64;
    for result in results {
        let result = object(result, &["event_id", "verdict"])?;
        if !ids.insert(string(&result["event_id"])?) {
            return Err(());
        }
        match string(&result["verdict"])? {
            "P" => passes = passes.checked_add(1).ok_or(())?,
            "F" => failures = failures.checked_add(1).ok_or(())?,
            _ => return Err(()),
        }
    }
    if u64::try_from(results.len()).map_err(|_| ())? != u64::from(window) {
        return Ok(None);
    }
    if passes.checked_mul(100).ok_or(())?
        >= u64::from(pass).checked_mul(u64::from(window)).ok_or(())?
    {
        return Ok(Some(Trigger {
            targets: down,
            reason: "worker_pass_trigger",
        }));
    }
    if failures.checked_mul(100).ok_or(())?
        >= u64::from(fail).checked_mul(u64::from(window)).ok_or(())?
    {
        return Ok(Some(Trigger {
            targets: up,
            reason: "worker_fail_trigger",
        }));
    }
    Ok(None)
}
