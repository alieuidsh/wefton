use super::{
    DataRetentionRequest, PruneScope, batch,
    prune::{self, Candidate, Tally, bump, category_of},
    unavailable,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::agents::{AgentLockRequest, AgentService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StatePorts, StorePort,
};

const PENDING: &str = "retention-pending";
const INDEXED: &str = "indexed-v1";

struct Pass<'a> {
    state: &'a dyn StatePorts,
    agents: &'a dyn AgentService,
    boundary: &'a dyn FilesystemBoundary,
    request: &'a DataRetentionRequest,
    store: &'a dyn StorePort,
    scope: PruneScope,
}

#[derive(Default)]
pub(super) struct Split {
    pub removed: Tally,
    pub kept: Tally,
}

pub(super) struct Outcome {
    removed: Vec<JsonValue>,
    kept: Vec<JsonValue>,
}

impl Split {
    fn from_paths(removed: &[JsonValue], kept: &[JsonValue]) -> Result<Self, WeftonError> {
        let mut split = Self::default();
        for (tally, paths) in [(&mut split.removed, removed), (&mut split.kept, kept)] {
            for path in paths {
                let JsonValue::String(path) = path else {
                    return Err(unavailable("retention_path_invalid"));
                };
                bump(tally, &category_of(std::path::Path::new(path)), 1)?;
            }
        }
        Ok(split)
    }

    pub(super) fn merge(&mut self, other: Self) -> Result<(), WeftonError> {
        for (mine, theirs) in [
            (&mut self.removed, other.removed),
            (&mut self.kept, other.kept),
        ] {
            for (category, count) in theirs {
                bump(mine, &category, count)?;
            }
        }
        Ok(())
    }
}

fn invalid_time() -> WeftonError {
    let mut error = unavailable("retention_time_out_of_range");
    error.code = ErrorCode::InvalidInput;
    error
}

fn time_parts(value: SystemTime) -> Result<(u64, u32), WeftonError> {
    let duration = value
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid_time())?;
    Ok((duration.as_secs(), duration.subsec_nanos()))
}

fn slash_path(path: &Path) -> Result<String, WeftonError> {
    path.to_str()
        .map(|text| text.replace('\\', "/"))
        .ok_or_else(|| unavailable("retention_path_invalid"))
}

fn pack(item: &Candidate) -> Result<JsonValue, WeftonError> {
    let path = slash_path(&item.path)?;
    let path = path.as_str();
    let (birth, birth_nanos) = time_parts(item.identity.birth_time)?;
    let (modified, modified_nanos) = time_parts(item.modified)?;
    Ok(JsonValue::String(
        serde_json::json!([
            path,
            item.agent_id,
            item.identity.device,
            item.identity.inode,
            birth,
            birth_nanos,
            modified,
            modified_nanos
        ])
        .to_string(),
    ))
}

fn unpack(value: &JsonValue) -> Result<Candidate, WeftonError> {
    let error = || unavailable("retention_intent_invalid");
    let JsonValue::String(text) = value else {
        return Err(error());
    };
    let values: Vec<serde_json::Value> = serde_json::from_str(text).map_err(|_| error())?;
    if values.len() != 8 {
        return Err(error());
    }
    let path = PathBuf::from(values[0].as_str().ok_or_else(error)?);
    let components: Vec<_> = path.components().collect();
    if !matches!(components.as_slice(), [Component::Normal(root), Component::Normal(_)] if ["runs", "replies", "temp"].iter().any(|name| root == name))
    {
        return Err(error());
    }
    let agent_id = values[1]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(error)?
        .to_string();
    let number = |index: usize| values[index].as_u64().ok_or_else(error);
    let time = |seconds: usize, nanos: usize| {
        let nanos = u32::try_from(number(nanos)?).map_err(|_| invalid_time())?;
        if nanos >= 1_000_000_000 {
            return Err(invalid_time());
        }
        UNIX_EPOCH
            .checked_add(Duration::new(number(seconds)?, nanos))
            .ok_or_else(invalid_time)
    };
    Ok(Candidate {
        path,
        agent_id,
        identity: EntryIdentity {
            device: number(2)?,
            inode: number(3)?,
            birth_time: time(4, 5)?,
            kind: EntryKind::File,
        },
        modified: time(6, 7)?,
    })
}

fn plan_hash(files: &[JsonValue]) -> Result<String, WeftonError> {
    let mut hash = Sha256::new();
    for file in files {
        let JsonValue::String(text) = file else {
            return Err(unavailable("retention_intent_invalid"));
        };
        let size =
            u64::try_from(text.len()).map_err(|_| unavailable("retention_count_out_of_range"))?;
        hash.update(size.to_be_bytes());
        hash.update(text.as_bytes());
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

impl Pass<'_> {
    fn audit(
        &self,
        id: &str,
        action: &str,
        mut fields: BTreeMap<String, JsonValue>,
    ) -> Result<AuditObligation, WeftonError> {
        let fresh = wefton_foundation::core_ids::new_id("evt")?;
        let event_id = wefton_foundation::core_ids::opaque_id_text(&fresh);
        let key = format!(
            "audit.obligation/{}",
            event_id
                .bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        fields.insert("outboxKey".into(), JsonValue::String(key.clone()));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            &self.request.actor,
            action,
            &JsonValue::String(self.request.project.id.clone()),
            &JsonValue::String(id.into()),
            &JsonValue::Object(fields),
            &wefton_foundation::redact::held_value_registry(),
        )?;
        Ok(AuditObligation {
            key,
            after_seq: 0,
            event,
        })
    }

    fn confirmed(
        &self,
        key: &str,
        id: &str,
        actor: &str,
        action: &str,
        plan: Option<&str>,
    ) -> Result<(), WeftonError> {
        if self.store.get("audit-obligations", key)?.is_some() {
            let mut error = unavailable("retention_audit_pending");
            error.code = ErrorCode::IoError;
            error.details.insert(
                "keys".into(),
                JsonValue::Array(vec![JsonValue::String(key.into())]),
            );
            return Err(error);
        }
        let events = self.state.audit().read_actions(&[action], &mut |_| {})?;
        let found = events.iter().filter(|event| event.seq > 0 && event.actor == actor
            && event.scope == JsonValue::String(self.request.project.id.clone())
            && event.correlation_id == JsonValue::String(id.into())
            && matches!(&event.data, JsonValue::Object(data) if data.get("outboxKey") == Some(&JsonValue::String(key.into()))
                && plan.is_none_or(|hash| data.get("planHash") == Some(&JsonValue::String(hash.into()))))).count();
        if found != 1 {
            return Err(unavailable("retention_audit_unconfirmed"));
        }
        Ok(())
    }

    fn commit(
        &self,
        collection: &str,
        id: &str,
        fields: BTreeMap<String, JsonValue>,
        obligation: &AuditObligation,
    ) -> Result<(), WeftonError> {
        // Keep the durable history and its much smaller replay set in the
        // same transaction. A legacy intent has no pending record.
        let mut changes = vec![AuditedChange::Insert {
            collection: collection.into(),
            record: InsertRecord {
                id: id.into(),
                fields,
            },
        }];
        if collection == "retention-intents" {
            changes.push(AuditedChange::Insert {
                collection: PENDING.into(),
                record: InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::new(),
                },
            });
        } else if let Some(row) = self.store.get(PENDING, id)? {
            changes.push(AuditedChange::Delete {
                collection: PENDING.into(),
                id: id.into(),
                version: row.version,
            });
        }
        self.store
            .commit_audited_at_head(&changes, std::slice::from_ref(obligation))?;
        Ok(())
    }

    fn finish(
        &self,
        id: &str,
        key: &str,
        actor: &str,
        plan: &str,
        items: &[Candidate],
    ) -> Result<Outcome, WeftonError> {
        let owner = self
            .request
            .data_dir
            .to_str()
            .ok_or_else(|| unavailable("retention_path_invalid"))?;
        let (removed, kept) = batch::guarded(self.state, self.request, |protected| {
            if protected {
                return Err(unavailable("audit_pending"));
            }
            self.confirmed(key, id, actor, "retention.intent", Some(plan))?;
            let mut removed = Vec::new();
            let mut kept = Vec::new();
            for (index, item) in items.iter().enumerate() {
                let path = slash_path(&item.path)?;
                let path = path.as_str();
                // The confirmed intent supplies both the identity and a
                // unique private destination. A retry after rename must
                // never touch a replacement at the original name.
                let stage = PathBuf::from(format!(".wefton-removing-{id}-{index}"));
                if let Some(actual) = self.boundary.stat(&stage)? {
                    if actual != item.identity {
                        return Err(unavailable("retention_stage_changed"));
                    }
                    self.boundary
                        .retire_entry(None, &stage, &item.identity, None, owner)?;
                    removed.push(JsonValue::String(path.into()));
                    continue;
                }
                if self.boundary.stat(&item.path)?.is_none() {
                    removed.push(JsonValue::String(path.into()));
                    continue;
                }
                let lock_request = AgentLockRequest {
                    project_id: self.request.project.id.clone(),
                    agent_id: item.agent_id.clone(),
                    kind: "retention".into(),
                    pid: 0,
                    heartbeat_ms: 5_000,
                    stale_ms: 120_000,
                };
                let lock = match self.agents.wait_agent_lock(&lock_request, Duration::ZERO) {
                    Ok(lock) if lock.is_held() && !lock.lost() => lock,
                    Ok(lock) => {
                        let _ = lock.release();
                        kept.push(JsonValue::String(path.into()));
                        continue;
                    }
                    Err(error)
                        if super::is_lock_timeout(&error) || error.code == ErrorCode::Conflict =>
                    {
                        kept.push(JsonValue::String(path.into()));
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let matches_candidate = |candidate: &Candidate| {
                    candidate.path == item.path
                        && candidate.identity == item.identity
                        && candidate.modified == item.modified
                        && candidate.agent_id == item.agent_id
                };
                let eligible = match prune::candidate_at(
                    self.state,
                    self.boundary,
                    self.request,
                    &item.path,
                    self.scope,
                ) {
                    Ok(candidate) => candidate.as_ref().is_some_and(matches_candidate),
                    Err(error) => {
                        let _ = lock.release();
                        return Err(error);
                    }
                };
                let result = if eligible && lock.is_held() && !lock.lost() {
                    lock.heartbeat().and_then(|()| {
                        if lock.lost() || !lock.is_held() {
                            return Ok(false);
                        }
                        // A manual inventory may contain files the adapter
                        // cannot claim. Refusal before mutation is a keep.
                        // Failures after acquisition must leave the intent open.
                        if self.scope == PruneScope::Manual
                            && let Err(error) =
                                self.boundary
                                    .acquire_owned(&item.path, &item.identity, owner)
                        {
                            if error.code == ErrorCode::Unsupported {
                                return Ok(false);
                            }
                            return Err(error);
                        }
                        self.boundary.retire_entry(
                            Some(&item.path),
                            &stage,
                            &item.identity,
                            (self.scope == PruneScope::Scheduled).then_some(item.modified),
                            owner,
                        )?;
                        Ok(true)
                    })
                } else {
                    Ok(false)
                };
                let release = lock.release();
                let was_removed = result?;
                release?;
                if was_removed {
                    removed.push(JsonValue::String(path.into()));
                } else {
                    kept.push(JsonValue::String(path.into()));
                }
            }
            Ok((removed, kept))
        })?;
        let paths = Outcome {
            removed: removed.clone(),
            kept: kept.clone(),
        };
        let action = if removed.is_empty() {
            "retention.kept"
        } else {
            "retention.pruned"
        };
        let fields = BTreeMap::from([
            ("removed".into(), JsonValue::Array(removed)),
            ("kept".into(), JsonValue::Array(kept)),
        ]);
        let obligation = self.audit(id, action, fields.clone())?;
        self.commit("retention-outcomes", id, fields, &obligation)?;
        self.confirmed(&obligation.key, id, &self.request.actor, action, None)
            .map_err(|error| committed(error, &obligation.key))?;
        Ok(paths)
    }
}

fn committed(mut error: WeftonError, key: &str) -> WeftonError {
    error
        .details
        .insert("committed".into(), JsonValue::Bool(true));
    error
        .details
        .entry("keys".into())
        .or_insert_with(|| JsonValue::Array(vec![JsonValue::String(key.into())]));
    error
}

pub(super) fn apply_reports(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    files: &[prune::ReportFile],
) -> Result<Split, WeftonError> {
    let mut split = Split::default();
    if request.dry_run {
        for file in files {
            bump(&mut split.removed, file.class, 1)?;
        }
        return Ok(split);
    }
    let store = state.project_store(&request.project.id)?;
    for file in files {
        if !prune::report_unchanged(state, request, file, boundary)? {
            bump(&mut split.kept, file.class, 1)?;
            continue;
        }
        let current = boundary.stat(&file.path)?;
        if current != Some(file.identity.clone()) {
            bump(&mut split.kept, file.class, 1)?;
            continue;
        }
        crate::ops_retention_removal::remove_manual(store, boundary, &file.path, &file.identity)?;
        bump(&mut split.removed, file.class, 1)?;
    }
    Ok(split)
}

pub(super) fn apply(
    state: &dyn StatePorts,
    agents: &dyn AgentService,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    candidates: &[Candidate],
    scope: PruneScope,
) -> Result<Split, WeftonError> {
    let pass = Pass {
        state,
        agents,
        boundary,
        request,
        store: state.project_store(&request.project.id)?,
        scope,
    };
    let mut counts = Split::default();
    let mut processed = Vec::new();
    if !request.dry_run {
        // One migration scan under maintenance.lock. Publish the marker
        // only after every old intent has a confirmed outcome.
        let list = |collection: &str| {
            let wefton_state_ports::store::Bounded::Complete(rows) =
                pass.store
                    .list_bounded(collection, &|_| true, 32_768, 32_768)?
            else {
                return Err(unavailable("retention_pending_limit"));
            };
            Ok(rows)
        };
        let index = list(PENDING)?;
        let indexed = index.iter().any(|row| row.id == INDEXED);
        let intents = if indexed {
            index
                .into_iter()
                .filter(|row| row.id != INDEXED)
                .map(|row| {
                    pass.store
                        .get("retention-intents", &row.id)?
                        .ok_or_else(|| unavailable("retention_intent_invalid"))
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            list("retention-intents")?
        };
        let migrate = !indexed && (!intents.is_empty() || !candidates.is_empty());
        for intent in intents {
            if pass.store.get("retention-outcomes", &intent.id)?.is_some() {
                continue;
            }
            let (
                Some(JsonValue::Array(files)),
                Some(JsonValue::String(key)),
                Some(JsonValue::String(actor)),
            ) = (
                intent.fields.get("files"),
                intent.fields.get("auditKey"),
                intent.fields.get("actor"),
            )
            else {
                return Err(unavailable("retention_intent_invalid"));
            };
            if scope == PruneScope::Scheduled
                && !matches!(actor.as_str(), "system:runner" | "system:maintenance")
            {
                // Only a person can resume a person's broader deletion plan.
                // Exclude its paths from any fresh scheduled intent too.
                for file in files {
                    processed.push(unpack(file)?.path);
                }
                continue;
            }
            let plan = plan_hash(files)?;
            pass.confirmed(key, &intent.id, actor, "retention.intent", Some(&plan))?;
            let old = files.iter().map(unpack).collect::<Result<Vec<_>, _>>()?;
            if scope == PruneScope::Scheduled
                && old.iter().any(|item| {
                    !item
                        .path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| prune::scheduled_name(&category_of(&item.path), name))
                })
            {
                return Err(unavailable("retention_intent_invalid"));
            }
            let finished = pass.finish(&intent.id, key, actor, &plan, &old)?;

            let kept: Vec<_> = finished
                .kept
                .into_iter()
                .filter(|path| {
                    matches!(path, JsonValue::String(text)
                        if candidates.iter().any(|candidate| candidate.path.to_str().is_some_and(|native| native.replace('\\', "/") == *text)))
                })
                .collect();
            counts.merge(Split::from_paths(&finished.removed, &kept)?)?;
            processed.extend(old.into_iter().map(|candidate| candidate.path));
        }
        if migrate {
            pass.store.insert(
                PENDING,
                &InsertRecord {
                    id: INDEXED.into(),
                    fields: BTreeMap::new(),
                },
            )?;
        }
    }
    let fresh: Vec<_> = candidates
        .iter()
        .filter(|candidate| !processed.contains(&candidate.path))
        .cloned()
        .collect();
    if fresh.is_empty() {
        return Ok(counts);
    }
    if request.dry_run {
        return Ok(Split {
            removed: prune::tally_candidates(&fresh)?,
            kept: Tally::new(),
        });
    }
    let fresh_id = wefton_foundation::core_ids::new_id("evt")?;
    let id = wefton_foundation::core_ids::opaque_id_text(&fresh_id);
    let files = fresh.iter().map(pack).collect::<Result<Vec<_>, _>>()?;
    let plan = plan_hash(&files)?;
    let mut rules = BTreeMap::new();
    for (category, rule) in prune::CATEGORY_RULES {
        let days = prune::limit_for_key(request, rule)?;
        rules.insert(
            category.into(),
            JsonValue::Object(BTreeMap::from([
                ("rule".into(), JsonValue::String(rule.into())),
                ("days".into(), JsonValue::Number(JsonNumber::Unsigned(days))),
            ])),
        );
    }
    let rules = JsonValue::Object(rules);
    let obligation = pass.audit(
        id,
        "retention.intent",
        BTreeMap::from([
            ("planHash".into(), JsonValue::String(plan.clone())),
            ("categoryRules".into(), rules.clone()),
        ]),
    )?;
    let fields = BTreeMap::from([
        ("files".into(), JsonValue::Array(files)),
        ("categoryRules".into(), rules),
        ("auditKey".into(), JsonValue::String(obligation.key.clone())),
        ("actor".into(), JsonValue::String(request.actor.clone())),
    ]);
    pass.commit("retention-intents", id, fields, &obligation)?;
    pass.confirmed(
        &obligation.key,
        id,
        &request.actor,
        "retention.intent",
        Some(&plan),
    )
    .map_err(|error| committed(error, &obligation.key))?;
    let finished = pass
        .finish(id, &obligation.key, &request.actor, &plan, &fresh)
        .map_err(|error| committed(error, &obligation.key))?;
    counts.merge(Split::from_paths(&finished.removed, &finished.kept)?)?;
    Ok(counts)
}
