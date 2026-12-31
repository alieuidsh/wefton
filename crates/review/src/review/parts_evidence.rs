use super::{ledger, parts};
use crate::review_record::RecordRequest;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
type Fields = BTreeMap<String, V>;
fn invalid() -> WeftonError {
    crate::review_assign::err_with_reason(
        ErrorCode::Conflict,
        "Inconsistent part evidence",
        "review_parts_conflict",
    )
}
fn object(v: Option<&V>) -> Result<&Fields, WeftonError> {
    if let Some(V::Object(f)) = v {
        Ok(f)
    } else {
        Err(invalid())
    }
}
pub(crate) fn bind(
    before: &Fields,
    after: &mut Fields,
    part: &str,
    oid: &str,
    r: &RecordRequest,
) -> Result<(), WeftonError> {
    let Some(V::Object(entries)) = after.get_mut(parts::PART_VERDICTS_FIELD) else {
        return Err(invalid());
    };
    let Some(V::Object(e)) = entries.get_mut(part) else {
        return Err(invalid());
    };
    e.insert("reviewedOid".into(), V::String(oid.into()));
    e.insert(
        "findings".into(),
        V::Array(r.findings.iter().map(ledger::encode_finding).collect()),
    );
    e.insert(
        "checks".into(),
        V::Array(
            r.checks
                .iter()
                .flatten()
                .map(|c| {
                    V::Object(BTreeMap::from([
                        ("name".into(), V::String(c.name.clone())),
                        (
                            "exit".into(),
                            V::Number(
                                u64::try_from(c.exit_code)
                                    .map(JsonNumber::Unsigned)
                                    .unwrap_or(JsonNumber::from_i64(c.exit_code)),
                            ),
                        ),
                    ]))
                })
                .collect(),
        ),
    );
    if let Some(V::Object(old)) = before.get(parts::PART_VERDICTS_FIELD)
        && let Some(V::Object(previous)) = old.get(part)
    {
        let mut fact = previous.clone();
        let repair = fact.remove("repairEvidence");
        let original_source = fact.remove("entrySource");
        let source = e.remove("entrySource");
        let replay = fact == *e;
        if let Some(value) = if replay { original_source } else { source } {
            e.insert("entrySource".into(), value);
        }
        if replay {
            if let Some(repair) = repair {
                e.insert("repairEvidence".into(), repair);
            }
        } else if matches!(before.get("reviews"), Some(V::Array(reviews)) if reviews.iter().any(|review| matches!(review, V::Object(row) if row.get("partEvidence") == before.get(parts::PART_VERDICTS_FIELD))))
        {
            return Err(invalid());
        }
    }
    Ok(())
}
pub(crate) fn combine(
    fields: &Fields,
    state: &parts::PartsState,
    oid: &str,
    r: &mut RecordRequest,
) -> Result<(), WeftonError> {
    let entries = object(fields.get(parts::PART_VERDICTS_FIELD))?;
    r.findings.clear();
    let mut checks = Vec::new();
    for p in &state.parts {
        let e = object(entries.get(&p.part))?;
        for (key, expected) in [
            ("reviewedOid", oid),
            ("reviewer", &p.reviewer),
            ("request", &p.request),
        ] {
            if e.get(key) != Some(&V::String(expected.into())) {
                return Err(invalid());
            }
        }
        let (Some(V::Array(f)), Some(V::Array(c))) = (e.get("findings"), e.get("checks")) else {
            return Err(invalid());
        };
        for v in f {
            r.findings.push(ledger::decode_finding(v)?);
        }
        for v in c {
            let row = object(Some(v))?;
            let Some(V::String(name)) = row.get("name") else {
                return Err(invalid());
            };
            let exit_code = match row.get("exit") {
                Some(V::Number(JsonNumber::Signed(n))) => *n,
                Some(V::Number(JsonNumber::Unsigned(n))) => {
                    i64::try_from(*n).map_err(|_| invalid())?
                }
                _ => return Err(invalid()),
            };
            checks.push(wefton_review_rules::review_directives::CheckLine {
                name: name.clone(),
                exit_code,
            });
        }
    }
    r.checks = Some(checks);
    Ok(())
}
