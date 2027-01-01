use super::*;

fn object(entries: impl IntoIterator<Item = (String, JsonValue)>) -> JsonValue {
    JsonValue::Object(entries.into_iter().collect())
}
fn strval(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}
fn field<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a JsonValue> {
    record.fields.get(key)
}
fn string<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match field(record, key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}
fn valid_id(id: &str) -> bool {
    wefton_foundation::core_ids::validate_id(id).is_ok()
}
fn agent(registry: &AgentRegistry, id: &str) -> Result<StoredRecord, WeftonError> {
    if !valid_id(id) {
        return Err(not_found_id(id));
    }
    stored_agent(registry, id)?.ok_or_else(|| not_found_id(id))
}
fn project(registry: &AgentRegistry, id: &str) -> Result<(), WeftonError> {
    if !valid_id(id) {
        return Err(coded_error(
            ErrorCode::NotFound,
            "project not found".to_string(),
            None,
            &[("id", strval(id))],
        ));
    }
    require_project(registry, id)
}
pub(super) fn project_rows(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let wefton_state_ports::store::Bounded::Complete(mut rows) =
        registry._state.project_store(project_id)?.list_bounded(
            AGENTS_COLLECTION,
            &|r| string(r, "projectId") == Some(project_id),
            65_536,
            65_536,
        )?
    else {
        return Err(coded_error(
            ErrorCode::LimitExceeded,
            "Too many agents to resolve seat paths / 席位過多".into(),
            Some("agent_scan_limit"),
            &[],
        ));
    };
    resolve_worktrees(&mut rows);
    Ok(rows)
}
fn spread(record: &StoredRecord) -> Fields {
    let mut values = record.fields.clone();
    values.insert("id".to_string(), strval(&record.id));
    values.insert(
        "version".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(record.version)),
    );
    values
}
fn turn(record: &StoredRecord, normalize: bool) -> JsonValue {
    if string(record, "status") != Some("BUSY") {
        return JsonValue::Null;
    }
    match field(record, "currentTurn") {
        Some(JsonValue::Object(fields)) => {
            let mut fields = fields.clone();
            if normalize && matches!(fields.get("lastEventAt"), None | Some(JsonValue::Null)) {
                let v = fields.get("startedAt").cloned().unwrap_or(JsonValue::Null);
                fields.insert("lastEventAt".to_string(), v);
            }
            JsonValue::Object(fields)
        }
        _ => JsonValue::Null,
    }
}
fn agent_value(record: &StoredRecord, normalize: bool) -> JsonValue {
    let mut fields = spread(record);
    fields.remove(wefton_state_ports::stall_zero::MODEL_RETRY_EPOCH);
    fields.insert("currentTurn".to_string(), turn(record, normalize));
    JsonValue::Object(fields)
}
fn nullable(record: &StoredRecord, key: &str) -> JsonValue {
    field(record, key).cloned().unwrap_or(JsonValue::Null)
}
fn iso(time: std::time::SystemTime) -> String {
    let d = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let days = (d.as_secs() / 86_400) as i64;
    let seconds = d.as_secs() % 86_400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        d.subsec_millis()
    )
}
fn audit_for<'a>(
    events: &'a [wefton_state_ports::audit::AuditRecord],
    id: &str,
) -> Vec<&'a wefton_state_ports::audit::AuditRecord> {
    let target = format!("agent:{id}");
    events
        .iter()
        .filter(|a| a.actor == target || matches!(&a.scope, JsonValue::String(s) if s == &target))
        .collect()
}
fn brief(record: &StoredRecord) -> JsonValue {
    let mut o = Fields::new();
    o.insert("id".to_string(), strval(&record.id));
    o.insert("name".to_string(), nullable(record, "name"));
    for key in ["role", "status"] {
        if let Some(v) = field(record, key) {
            o.insert(key.to_string(), v.clone());
        }
    }
    JsonValue::Object(o)
}
pub(super) fn get(registry: &AgentRegistry, id: &str) -> Result<JsonValue, WeftonError> {
    Ok(agent_value(&agent(registry, id)?, false))
}
pub(super) fn refs(registry: &AgentRegistry, id: &str) -> Result<Vec<JsonValue>, WeftonError> {
    let subject = agent(registry, id)?;
    let project_id = string(&subject, "projectId").unwrap_or("");
    let agents = project_rows(registry, project_id)?;
    let references = match field(&subject, "refs") {
        Some(JsonValue::Array(items)) => items.as_slice(),
        _ => &[],
    };
    Ok(references
        .iter()
        .map(|item| {
            let mut result = Fields::new();
            if let JsonValue::Object(item) = item {
                for key in ["agentId", "alias"] {
                    if let Some(v) = item.get(key) {
                        result.insert(key.to_string(), v.clone());
                    }
                }
                let target = match item.get("agentId") {
                    Some(JsonValue::String(id)) => agents.iter().find(|a| &a.id == id),
                    _ => None,
                };
                for key in ["name", "worktree"] {
                    result.insert(
                        key.to_string(),
                        target.map_or(JsonValue::Null, |a| nullable(a, key)),
                    );
                }
                let status = target
                    .and_then(|a| field(a, "status"))
                    .filter(|v| !matches!(v, JsonValue::Null))
                    .cloned()
                    .unwrap_or_else(|| strval("MISSING"));
                result.insert("status".to_string(), status);
            } else {
                result.insert("name".to_string(), JsonValue::Null);
                result.insert("worktree".to_string(), JsonValue::Null);
                result.insert("status".to_string(), strval("MISSING"));
            }
            JsonValue::Object(result)
        })
        .collect())
}

fn projection_worktree_key(path: &std::path::Path, windows: bool) -> std::ffi::OsString {
    if windows {
        std::ffi::OsString::from(path.to_string_lossy().to_lowercase())
    } else {
        path.as_os_str().to_os_string()
    }
}

pub(super) fn list(
    registry: &AgentRegistry,
    project_id: &str,
    status: Option<&str>,
    role: Option<&str>,
    all: bool,
) -> Result<Vec<JsonValue>, WeftonError> {
    if let Some(value) = status
        && !["IDLE", "BUSY", "RETIRED"].contains(&value)
    {
        return Err(coded_error(
            ErrorCode::InvalidInput,
            "status must be IDLE, BUSY or RETIRED (reason: status_invalid)".to_string(),
            Some("status_invalid"),
            &[("status", strval(value))],
        ));
    }
    project(registry, project_id)?;
    let mut rows = project_rows(registry, project_id)?;
    rows.sort_by(|a, b| {
        string(a, "createdAt")
            .unwrap_or("")
            .cmp(string(b, "createdAt").unwrap_or(""))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut paths = BTreeMap::new();
    for row in &rows {
        if let Some(path) = string(row, "worktree").filter(|s| !s.is_empty()) {
            let resolved = match registry
                ._state
                .filesystem()
                .real_path(std::path::Path::new(path))
            {
                Ok(path) => path,
                // Retirement preserves the path for history even after retention removes it.
                Err(error)
                    if error.code == ErrorCode::NotFound
                        && string(row, "status") == Some("RETIRED") =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            paths.insert(
                row.id.clone(),
                projection_worktree_key(&resolved, cfg!(target_os = "windows")),
            );
        }
    }
    let events = registry._state.audit().read_since(0, &mut |_| {})?;
    let mut result = Vec::new();
    for row in &rows {
        if status.is_some_and(|v| string(row, "status") != Some(v))
            || role.is_some_and(|v| string(row, "role") != Some(v))
        {
            continue;
        }
        let hidden = string(row, "role") == Some("reviewer")
            && string(row, "status") == Some("IDLE")
            && string(row, "purpose") == Some("one-shot review")
            && string(row, "name")
                .and_then(|s| s.strip_prefix("auto-review-"))
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if !all && hidden {
            continue;
        }
        let peers: Vec<&StoredRecord> = rows
            .iter()
            .filter(|other| {
                other.id != row.id
                    && string(other, "status") != Some("RETIRED")
                    && paths
                        .get(&row.id)
                        .is_some_and(|p| paths.get(&other.id) == Some(p))
            })
            .collect();
        let peers_json = peers
            .iter()
            .map(|p| {
                object([
                    ("agentId".to_string(), strval(&p.id)),
                    (
                        "name".to_string(),
                        field(p, "name")
                            .filter(|v| !matches!(v, JsonValue::Null))
                            .cloned()
                            .unwrap_or_else(|| strval(&p.id)),
                    ),
                ])
            })
            .collect();
        let mut values = spread(row);
        values.insert(
            "sharedWorktreeWith".to_string(),
            JsonValue::Array(peers_json),
        );
        if !peers.is_empty() {
            let names: Vec<&str> = peers
                .iter()
                .map(|p| string(p, "name").unwrap_or(&p.id))
                .collect();
            values.insert("warningReason".to_string(), strval("shared_worktree"));
            values.insert("warning".to_string(), JsonValue::String(format!("Shares the worktree with {}. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention.", names.join(", "))));
        }
        values.insert("currentTurn".to_string(), turn(row, true));
        let audit = audit_for(&events, &row.id).last().map(|event| event.ts);
        let turn_at = if string(row, "status") == Some("BUSY") {
            match field(row, "currentTurn") {
                Some(JsonValue::Object(turn)) => match turn.get("lastEventAt") {
                    Some(JsonValue::String(value)) => {
                        parse_iso_time(value).map(|time| (time, value))
                    }
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        };
        let activity = match (audit, turn_at) {
            (Some(audit_time), Some((turn_time, value))) if turn_time > audit_time => strval(value),
            (Some(audit_time), _) => strval(&iso(audit_time)),
            (None, Some((_, value))) => strval(value),
            (None, None) => JsonValue::Null,
        };
        values.insert("lastActivityAt".to_string(), activity);
        values.insert(
            "activeSession".to_string(),
            strval(if string(row, "status") == Some("RETIRED") {
                "no"
            } else {
                "unknown"
            }),
        );
        result.push(JsonValue::Object(values));
    }
    Ok(result)
}

pub(super) fn inspect(
    registry: &AgentRegistry,
    id: &str,
    limit: u32,
) -> Result<JsonValue, WeftonError> {
    if !(1..=100).contains(&limit) {
        return Err(coded_error(
            ErrorCode::InvalidInput,
            "limit must be an integer in [1, 100]".to_string(),
            None,
            &[],
        ));
    }
    let subject = agent(registry, id)?;
    let project_id = string(&subject, "projectId").unwrap_or("");
    let agents = project_rows(registry, project_id)?;
    let parent = string(&subject, "parentAgentId")
        .and_then(|p| agents.iter().find(|a| a.id == p))
        .map_or(JsonValue::Null, brief);
    let children = agents
        .iter()
        .filter(|a| string(a, "parentAgentId") == Some(id))
        .map(brief)
        .collect();
    let mut messages =
        registry
            ._state
            .project_store(project_id)?
            .list(MESSAGES_COLLECTION, &|r| {
                string(r, "project_id") == Some(project_id)
                    && (string(r, "from") == Some(id) || string(r, "to") == Some(id))
            })?;
    messages.sort_by_key(|r| decode_seq(&r.fields).unwrap_or(0));
    let inbox = messages
        .iter()
        .filter(|r| {
            string(r, "to") == Some(id)
                && matches!(
                    string(r, "delivery_state"),
                    Some("QUEUED" | "ROUTED" | "INJECTED")
                )
        })
        .count() as u64;
    let recent_messages = messages
        .iter()
        .skip(messages.len().saturating_sub(limit as usize))
        .map(|r| {
            let mut m = Fields::new();
            m.insert("id".to_string(), strval(&r.id));
            for (src, dst) in [
                ("type", "type"),
                ("delivery_state", "deliveryState"),
                ("from", "from"),
                ("to", "to"),
            ] {
                if let Some(v) = field(r, src) {
                    m.insert(dst.to_string(), v.clone());
                }
            }
            m.insert("queuedAt".to_string(), nullable(r, "queued_at"));
            m.insert(
                "direction".to_string(),
                strval(if string(r, "to") == Some(id) {
                    "in"
                } else {
                    "out"
                }),
            );
            JsonValue::Object(m)
        })
        .collect();
    let events = registry._state.audit().read_since(0, &mut |_| {})?;
    let audit = audit_for(&events, id);
    let recent_audit = audit
        .iter()
        .skip(audit.len().saturating_sub(limit as usize))
        .map(|a| {
            object([
                (
                    "seq".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(a.seq)),
                ),
                ("ts".to_string(), strval(&iso(a.ts))),
                ("action".to_string(), strval(&a.action)),
                ("actor".to_string(), strval(&a.actor)),
                ("scope".to_string(), a.scope.clone()),
            ])
        })
        .collect();
    let session = match registry
        ._state
        .project_store(project_id)?
        .get(SESSIONS_COLLECTION, id)?
    {
        None => JsonValue::Null,
        Some(r) => object(
            [
                "transport",
                "pluginVersion",
                "model",
                "effort",
                "writeAccess",
                "cwd",
                "createdAt",
                "updatedAt",
            ]
            .into_iter()
            .map(|k| (k.to_string(), nullable(&r, k))),
        ),
    };
    Ok(object([
        ("agent".to_string(), agent_value(&subject, true)),
        ("currentTurn".to_string(), turn(&subject, true)),
        ("parent".to_string(), parent),
        ("children".to_string(), JsonValue::Array(children)),
        ("worktree".to_string(), nullable(&subject, "worktree")),
        (
            "recentMessages".to_string(),
            JsonValue::Array(recent_messages),
        ),
        ("recentAudit".to_string(), JsonValue::Array(recent_audit)),
        (
            "inboxOpen".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(inbox)),
        ),
        ("runtimeSession".to_string(), session),
    ]))
}

pub(super) fn leader_status(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<JsonValue, WeftonError> {
    project(registry, project_id)?;
    let leases = crate::lease_store::lease_store(
        registry._state.clone(),
        Duration::from_millis(crate::lease_store::default_lease_ttl_ms()),
    )?;
    let lease = crate::lease_store::lease_status(&leases, project_id, registry._clock.now())?;
    let mut result = Fields::new();
    result.insert("projectId".to_string(), strval(project_id));
    if let Some(lease) = lease {
        result.insert("holderAgentId".to_string(), strval(&lease.leader_id));
        result.insert("holderActor".to_string(), JsonValue::String(lease.actor));
        result.insert(
            "epoch".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(lease.epoch)),
        );
        result.insert(
            "acquiredAt".to_string(),
            lease
                .acquired_at
                .map_or(JsonValue::Null, |time| strval(&iso(time))),
        );
        result.insert("expiresAt".to_string(), strval(&iso(lease.expires_at)));
        result.insert(
            "remainingSeconds".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(if lease.live {
                lease.remaining_seconds
            } else {
                0
            })),
        );
        result.insert(
            "state".to_string(),
            strval(if lease.live { "live" } else { "expired" }),
        );
    } else {
        for key in [
            "holderAgentId",
            "holderActor",
            "epoch",
            "acquiredAt",
            "expiresAt",
        ] {
            result.insert(key.to_string(), JsonValue::Null);
        }
        result.insert(
            "remainingSeconds".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        );
        result.insert("state".to_string(), strval("none"));
    }
    Ok(JsonValue::Object(result))
}

#[cfg(test)]
mod projection_worktree_key_tests {
    use super::projection_worktree_key;
    use std::path::Path;

    #[test]
    fn path_keys_keep_non_windows_case_and_backslashes() {
        assert_ne!(
            projection_worktree_key(Path::new("/work/A"), false).as_os_str(),
            projection_worktree_key(Path::new("/work/a"), false).as_os_str()
        );
        let backslash = projection_worktree_key(Path::new(r"/work/a\b"), false);
        let slash = projection_worktree_key(Path::new("/work/a/b"), false);
        assert_eq!(backslash.as_os_str(), std::ffi::OsStr::new(r"/work/a\b"));
        assert_ne!(backslash.as_os_str(), slash.as_os_str());
    }

    #[test]
    fn windows_path_keys_fold_case() {
        assert_eq!(
            projection_worktree_key(Path::new("C:/Work/A"), true).as_os_str(),
            projection_worktree_key(Path::new("c:/work/a"), true).as_os_str()
        );
        let backslash = projection_worktree_key(Path::new(r"C:/work/a\b"), true);
        let slash = projection_worktree_key(Path::new("C:/work/a/b"), true);
        assert_eq!(backslash.as_os_str(), std::ffi::OsStr::new(r"c:/work/a\b"));
        assert_ne!(backslash.as_os_str(), slash.as_os_str());
    }
}
