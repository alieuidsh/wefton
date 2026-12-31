use super::*;
use wefton_review::verify_checks::{CheckDefinition, required_check_definitions};
use wefton_review::verify_exec::CheckRunEvidence;
type V = JsonValue;
fn bad() -> WeftonError {
    refusal(
        "gate_receipt_invalid",
        "Incomplete or stale integration evidence.",
        "整合證據不完整或已過期。",
    )
}
fn number(n: u64) -> V {
    V::Number(JsonNumber::Unsigned(n))
}
fn text(s: &str) -> V {
    V::String(s.to_owned())
}
/// The checks owed for another platform: they cannot run here, so no gate on
/// this one asks for them.
pub(in super::super) fn owed_elsewhere(policy: &V) -> Result<Vec<String>, WeftonError> {
    Ok(plan(policy)?
        .1
        .into_iter()
        .filter(|spec| spec.platform != std::env::consts::OS)
        .map(|spec| spec.id)
        .collect())
}

/// Required checks that `owedChecks` names for the platform we are on: they
/// stay in the batch gate.
pub(super) fn ignored_owed(policy: &V) -> Vec<String> {
    let V::Object(root) = policy else {
        return Vec::new();
    };
    let Some(V::Object(integration)) = root.get("integration") else {
        return Vec::new();
    };
    let Some(V::Array(rows)) = integration.get("owedChecks") else {
        return Vec::new();
    };
    let required = match root
        .get("requiredChecks")
        .or_else(|| root.get("required_checks"))
    {
        Some(V::Array(names)) => names.as_slice(),
        _ => &[],
    };
    rows.iter()
        .filter_map(|row| match row {
            V::Object(row) if row.get("platform") == Some(&text(std::env::consts::OS)) => {
                match row.get("id") {
                    Some(id @ V::String(name)) if required.contains(id) => Some(name.clone()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

pub(super) fn plan(policy: &V) -> Result<(Vec<CheckDefinition>, Vec<owed::OwedSpec>), WeftonError> {
    let V::Object(root) = policy else {
        return Err(bad());
    };
    if root.contains_key("requiredChecks") && root.contains_key("required_checks") {
        return Err(bad());
    }
    let mut checks = required_check_definitions(policy)?;
    if let Some(V::Array(names)) = root
        .get("requiredChecks")
        .or_else(|| root.get("required_checks"))
        && names.len() != checks.len()
    {
        return Err(bad());
    }
    let mut specs = owed::owed_specs_for_policy(policy, std::env::consts::OS);
    if let Some(integration) = root.get("integration") {
        let V::Object(i) = integration else {
            return Err(bad());
        };
        if let Some(owed) = i.get("owedChecks") {
            let V::Array(rows) = owed else {
                return Err(bad());
            };
            let mut seen = std::collections::BTreeSet::new();
            for row in rows {
                let V::Object(row) = row else {
                    return Err(bad());
                };
                let (Some(V::String(id)), Some(V::String(platform))) =
                    (row.get("id"), row.get("platform"))
                else {
                    return Err(bad());
                };
                if let Some(check) = checks.iter().find(|c| c.name == *id)
                    && (row.get("argv").is_some_and(|v| {
                        v != &V::Array(check.argv.iter().map(|s| text(s)).collect())
                    }) || row
                        .get("timeout_s")
                        .is_some_and(|v| v != &number(check.timeout_s)))
                {
                    return Err(bad());
                }
                if !seen.insert((id, platform))
                    || !specs.iter().any(|s| s.id == *id && s.platform == *platform)
                {
                    return Err(bad());
                }
                if row
                    .get("timeout_s")
                    .is_some_and(|n| !matches!(n, V::Number(JsonNumber::Unsigned(1..=600))))
                    || row
                        .get("postPromotion")
                        .is_some_and(|v| !matches!(v, V::Bool(_)))
                {
                    return Err(bad());
                }
                if let Some(argv) = row.get("argv")
                    && !matches!(argv,V::Array(v) if !v.is_empty()&&v.iter().all(|x|matches!(x,V::String(s) if !s.is_empty()&&!s.contains('\0'))))
                {
                    return Err(bad());
                }
            }
        }
        if let Some(platforms) = i.get("nonBlockingPlatforms")
            && !matches!(platforms,V::Array(v) if v.iter().all(|x|matches!(x,V::String(p) if matches!(p.as_str(),"linux"|"windows"|"macos"))))
        {
            return Err(bad());
        }
    }
    for spec in &mut specs {
        if let Some(check) = checks.iter().find(|c| c.name == spec.id) {
            spec.argv.clone_from(&check.argv);
            spec.timeout_s = check.timeout_s;
        }
    }
    // An entry for the platform we are on makes its owed or post-promotion
    // row, and never takes a check out of the batch gate.
    checks.retain(|check| {
        !specs
            .iter()
            .any(|s| s.id == check.name && s.platform != std::env::consts::OS)
    });
    Ok((checks, specs))
}
pub(super) fn complete(r: &CheckRunEvidence) -> bool {
    !r.timed_out
        && !r.infra_error
        && !r.output_truncated
        && r.spawn_error.is_none()
        && r.exit_code.is_some()
        && !r.log_path.is_empty()
        && r.log_sha256.len() == 64
        && std::fs::read(&r.log_path)
            .is_ok_and(|b| wefton_foundation::sha256_hex(&b) == r.log_sha256)
}
pub(super) fn attempt(project: &str, r: &CheckRunEvidence) -> V {
    // The verdict bool is the one answer's, never a kept copy: a limit
    // hit or an infra fault is not a success, whatever the exit code.
    let passed = matches!(
        wefton_review::verify_exec::check_outcome(project, r),
        wefton_review::verify_exec::CheckOutcome::Passed
    );
    V::Object(BTreeMap::from([
        ("log".into(), text(&r.log_path)),
        ("digest".into(), text(&r.log_sha256)),
        ("complete".into(), V::Bool(complete(r))),
        ("success".into(), V::Bool(passed)),
        ("infraError".into(), V::Bool(r.infra_error)),
        ("truncated".into(), V::Bool(r.output_truncated)),
        ("limit".into(), limit_hit(&r.limit)),
    ]))
}

/// The limit that stopped the run, kept with the evidence: same shape as
/// the verify rows, so every reader names the setting that raises it.
fn limit_hit(limit: &Option<wefton_review::verify_exec::CheckLimitHit>) -> V {
    let Some(hit) = limit else {
        return V::Null;
    };
    V::Object(BTreeMap::from([
        ("kind".into(), text(hit.kind.name())),
        ("value".into(), number(hit.value)),
        ("unit".into(), text(hit.kind.unit())),
        (
            "scope".into(),
            text(if hit.raise.own { "check" } else { "budget" }),
        ),
        ("key".into(), text(hit.raise.key)),
        ("role".into(), text(&hit.role)),
    ]))
}
pub(super) fn not_run_here(name: &str, tip: &str) -> V {
    V::Object(BTreeMap::from([
        ("id".into(), text(name)),
        ("tip".into(), text(tip)),
        ("attempts".into(), number(0)),
        ("evidence".into(), V::Array(Vec::new())),
        ("outcome".into(), text("not_run_here")),
    ]))
}

pub(super) fn verify(
    state: &dyn StatePorts,
    p: &StoredRecord,
    b: &StoredRecord,
    tip: &str,
) -> Result<(), WeftonError> {
    let no_policy = V::Object(Default::default());
    let policy = p.fields.get("policy").unwrap_or(&no_policy);
    let (checks, specs) = plan(policy)?;
    use wefton_feature_ports::required_checks;
    let members = strings_field(b, "members");
    let waived_task = match (
        members.as_slice(),
        b.fields.get("unchecked").and_then(required_checks::object),
    ) {
        ([id], Some(word))
            if required_checks::string(word, "tip") == Some(tip)
                && ["by", "reason"].iter().all(|key| {
                    required_checks::string(word, key).is_some_and(|s| !s.trim().is_empty())
                }) =>
        {
            state.project_store(&p.id)?.get("tasks", id)?
        }
        _ => None,
    };
    let not_run_here = waived_task.as_ref().map_or_else(Vec::new, |task| {
        required_checks::required_not_run_here(policy, &task.fields)
    });
    let Some(V::Array(items)) = b.fields.get("checks") else {
        return Err(bad());
    };
    let ungated = checks.is_empty()
        && matches!(b.fields.get("unchecked"), Some(V::Object(u)) if u.get("tip") == Some(&text(tip)));
    if (checks.is_empty() && !ungated)
        || items.len() != checks.len()
        || (!ungated && u64_field(b, "gateRuns").unwrap_or_default() == 0)
    {
        return Err(bad());
    }
    let logs = state
        .filesystem()
        .bound_data_root()?
        .join("logs")
        .join("verify");
    let mut paths = std::collections::BTreeSet::new();
    for (check, item) in checks.iter().zip(items) {
        let V::Object(f) = item else {
            return Err(bad());
        };
        let Some(V::Array(runs)) = f.get("evidence") else {
            return Err(bad());
        };
        if f.get("id") != Some(&text(&check.name))
            || f.get("tip") != Some(&text(tip))
            || f.get("attempts") != Some(&number(runs.len() as u64))
        {
            return Err(bad());
        }
        match runs.len() {
            0 if f.get("outcome") == Some(&text("not_run_here"))
                && not_run_here.iter().any(|(name, _)| *name == check.name) => {}
            1 if f.get("outcome") == Some(&text("passed")) => {}
            2 if f.get("outcome") == Some(&text("flake_passed"))
                && f.get("waivedForTip") == Some(&text(tip))
                && wefton_review::integration_queue::has_flake_waiver(
                    state,
                    &p.id,
                    &check.name,
                    tip,
                )? => {}
            _ => return Err(bad()),
        }
        for (n, run) in runs.iter().enumerate() {
            let V::Object(r) = run else { return Err(bad()) };
            let Some(V::String(path)) = r.get("log") else {
                return Err(bad());
            };
            if std::path::Path::new(path).parent() != Some(&logs)
                || !paths.insert(path)
                || r.get("complete") != Some(&V::Bool(true))
                || r.get("success") != Some(&V::Bool(n + 1 == runs.len()))
                || r.get("infraError") != Some(&V::Bool(false))
                || r.get("truncated") != Some(&V::Bool(false))
            {
                return Err(bad());
            }
            let bytes = std::fs::read(path).map_err(|_| bad())?;
            if r.get("digest") != Some(&text(&wefton_foundation::sha256_hex(&bytes))) {
                return Err(bad());
            }
        }
    }
    let rows = wefton_review::integration_queue::list_owed(state, &p.id, Some(&b.id))?;
    if rows.len() != specs.len()
        || specs.iter().any(|s| {
            !rows.iter().any(|r| {
                owed::matches_spec(r, s, p.fields.get("policy").unwrap_or(&V::Null))
                    && field(r, "platform") == Some(&s.platform)
                    && field(r, "checkId") == Some(&s.id)
                    && field(r, "tip") == Some(tip)
            })
        })
    {
        return Err(bad());
    }
    if !stack::reviewed(state, &p.id, b, tip)? {
        return Err(bad());
    }
    Ok(())
}
