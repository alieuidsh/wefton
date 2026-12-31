use super::*;
fn attach_early_exit(fields: &mut BTreeMap<String, JsonValue>, error: &WeftonError) {
    if let Some(code) = error.details.get("exitCode")
        && !matches!(code, JsonValue::Null)
    {
        fields.insert("exitCode".into(), code.clone());
    }
    if let Some(JsonValue::String(signal)) = error.details.get("signal")
        && !signal.is_empty()
    {
        fields.insert("signal".into(), text(signal));
    }
    if let Some(JsonValue::String(method)) = error.details.get("method")
        && !method.is_empty()
    {
        fields.insert("earlyExitMethod".into(), text(method));
    }
    if let Some(JsonValue::String(tail)) = error.details.get("stderrTail") {
        let scrubbed = wefton_foundation::redact::scrub_secrets(
            tail,
            &wefton_foundation::redact::held_value_registry(),
        );
        let bounded = if scrubbed.len() > 2048 {
            let cut = scrubbed.len() - 2048;
            let boundary = (cut..scrubbed.len())
                .find(|idx| scrubbed.is_char_boundary(*idx))
                .unwrap_or(scrubbed.len());
            &scrubbed[boundary..]
        } else {
            scrubbed.as_str()
        };
        let bounded = bounded.trim();
        if !bounded.is_empty() {
            fields.insert("stderrTail".into(), text(bounded));
        }
    }
}

pub fn record_open(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    action: OpenAction,
    binding: Option<(&BackendSpawnRequest, &StartedTree, bool)>,
    opened: Result<&str, &WeftonError>,
) -> Result<(), RecordFailure> {
    let (iso, iso_reason, tree, tree_reason) = match (&opened, binding) {
        (Err(error), _) => {
            let reason = error_reason(error);
            (
                OpenResult::Refused,
                reason.clone(),
                OpenResult::Refused,
                reason,
            )
        }
        (Ok(_), None) => (
            OpenResult::Absent,
            "no_retained_binding".to_string(),
            OpenResult::Absent,
            "no_retained_binding".to_string(),
        ),
        (Ok(_), Some((_, started, _))) => {
            let status = &started.tree.assignment_status;
            if *status == AssignmentStatus::Verified {
                (
                    OpenResult::Started,
                    "none".to_string(),
                    OpenResult::Owned,
                    "none".to_string(),
                )
            } else {
                (
                    OpenResult::Started,
                    "none".to_string(),
                    OpenResult::Unverified,
                    format!("assignment_{}", lower_debug(status)),
                )
            }
        }
    };
    let action = action.as_str();
    let mut isolation = common(ids, "isolation", at, action, iso.as_str(), &iso_reason);
    let mut owned = common(
        ids,
        "owned-process-tree",
        at,
        action,
        tree.as_str(),
        &tree_reason,
    );
    if let Err(error) = opened {
        attach_early_exit(&mut isolation, error);
        attach_early_exit(&mut owned, error);
    }
    if let Some((request, started, outer_verified)) = binding {
        if let Ok(runtime_session) = opened {
            isolation.insert("runtimeSessionId".into(), text(runtime_session));
            if outer_verified {
                isolation.insert("innerSandbox".into(), text("disabled"));
                isolation.insert(
                    "innerSandboxReason".into(),
                    text("verified_outer_bubblewrap"),
                );
            }
        }
        isolation.insert("leaseId".into(), text(&request.lease.lease_id));
        isolation.insert("installId".into(), text(&request.lease.install_id));
        isolation.insert("profileRef".into(), text(&request.profile_ref));
        isolation.insert("spawnRequestId".into(), text(&request.request_id));
        isolation.insert(
            "backendInvocationId".into(),
            text(&started.tree.backend_invocation_id),
        );
        isolation.insert(
            "launchVersionRef".into(),
            text(&started.tree.launch_version_ref),
        );
        isolation.insert(
            "effectivePolicyRevision".into(),
            unsigned(started.effective_policy_revision),
        );
        isolation.insert(
            "startedAt".into(),
            match crate::session_command::host_launch_runtime::updated_at(started.started_at) {
                Ok(iso) => text(&iso),
                Err(_) => JsonValue::Null,
            },
        );
        let tree = &started.tree;
        owned.insert("treeId".into(), text(&tree.tree_id));
        owned.insert("rootPid".into(), unsigned(tree.root_pid.into()));
        owned.insert("rootStartIdentity".into(), text(&tree.root_start_identity));
        owned.insert("bootIdentity".into(), text(&tree.boot_identity));
        owned.insert("ownerEpoch".into(), unsigned(tree.owner_epoch));
        owned.insert(
            "supervisionMechanism".into(),
            text(&lower_debug(&tree.supervision_mechanism)),
        );
        owned.insert(
            "assignmentStatus".into(),
            text(tree.assignment_status.as_str()),
        );
        owned.insert("supervisionRef".into(), text(&tree.supervision_ref));
        owned.insert("lifecycleClaimRef".into(), text(&tree.lifecycle_claim_ref));
        owned.insert(
            "backendInvocationId".into(),
            text(&tree.backend_invocation_id),
        );
    }
    let mut failed = Vec::new();
    for (kind, fields) in [("isolation", isolation), ("owned-process-tree", owned)] {
        if let Err(error) = write_row(store, ids, kind, fields) {
            match RecordFailure::row(kind, error) {
                fatal @ RecordFailure::WriteRefused(_) => return Err(fatal),
                RecordFailure::Rows(kinds) => failed.extend(kinds),
            }
        }
    }
    finish(failed)
}

pub(super) fn cleanup_name(status: &CleanupStatus) -> &'static str {
    match status {
        CleanupStatus::VerifiedStopped => "verified_stopped",
        CleanupStatus::CleanupUnconfirmed => "cleanup_unconfirmed",
    }
}

pub fn record_turn(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    turn_id: &str,
    outcome: Result<&TurnResult, &WeftonError>,
    counts: &EventCounts,
    usage: Option<&RecordedTurnUsage>,
) -> Result<(), RecordFailure> {
    record_turn_at(store, ids, at, None, turn_id, outcome, counts, usage)
}

#[allow(clippy::too_many_arguments)]
pub fn record_turn_at(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    now: Option<std::time::SystemTime>,
    turn_id: &str,
    outcome: Result<&TurnResult, &WeftonError>,
    counts: &EventCounts,
    usage: Option<&RecordedTurnUsage>,
) -> Result<(), RecordFailure> {
    record_turn_with_intent(store, ids, at, now, turn_id, outcome, counts, usage, None)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::session_command) fn record_turn_with_intent(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    now: Option<std::time::SystemTime>,
    turn_id: &str,
    outcome: Result<&TurnResult, &WeftonError>,
    counts: &EventCounts,
    usage: Option<&RecordedTurnUsage>,
    intent: Option<wefton_state_ports::store::AuditedChange>,
) -> Result<(), RecordFailure> {
    let (result, reason) = match outcome {
        Ok(turn) => (
            match (&turn.status, turn.ok) {
                (TurnStatus::Completed, true) => RpcResult::Completed,
                (TurnStatus::TimedOut, _) => RpcResult::TimedOut,
                (TurnStatus::Cancelled, _) => RpcResult::Cancelled,
                _ => RpcResult::Failed,
            },
            turn.reason
                .as_deref()
                .map_or("none".to_string(), |reason| code(named(reason))),
        ),
        Err(error) => (RpcResult::Error, error_reason(error)),
    };
    let mut fields = common(ids, "native-rpc", at, "send_turn", result.as_str(), &reason);
    fields.insert("turnId".into(), text(turn_id));
    if let Some(account) = &ids.account_label {
        fields.insert("accountLabel".into(), text(account));
    }
    fields.insert("events".into(), counts.to_json());
    if let Some(pack) = counts.pack_layers {
        fields.insert("packLayer1Bytes".into(), unsigned(pack.layer1_bytes));
        fields.insert("packLayer2Bytes".into(), unsigned(pack.layer2_bytes));
        fields.insert(
            "packLayer3InlinedBytes".into(),
            unsigned(pack.layer3_inlined_bytes),
        );
        fields.insert(
            "packLayer3AvailableBytes".into(),
            unsigned(pack.layer3_available_bytes),
        );
        fields.insert("packFramingBytes".into(), unsigned(pack.framing_bytes));
    }
    let failure_input = match outcome {
        Ok(turn) if !turn.ok || turn.status != TurnStatus::Completed => Some((
            wefton_contracts::vendor_fault::VendorFault::from_turn(turn),
            turn.quota_windows.as_slice(),
            turn.failure_retry_after_ms,
            turn.reason.as_deref().unwrap_or(""),
        )),
        Err(error) => Some((
            wefton_contracts::vendor_fault::VendorFault::from_error_record(error),
            [].as_slice(),
            None,
            "",
        )),
        _ => None,
    };
    if let Some((fault, windows, retry_after_ms, failure_text)) = failure_input {
        let failure = wefton_session_rules::runtime_failure::turn_failure(
            &fault,
            windows,
            ids.model.as_deref(),
            retry_after_ms,
            now.unwrap_or(std::time::UNIX_EPOCH),
        );
        let mut class = crate::session_command::terminal_notice::failure_class_name(failure.class);
        if class == "unknown"
            && let Err(error) = outcome
            && let Some(reason) = crate::session_command::terminal_notice::native_exit_reason(error)
        {
            class = reason;
        }
        // A turn without an answer is its own cause, not an unknown one.
        if class == "unknown" && named(failure_text) != failure_text {
            class = named(failure_text);
        }
        fields.insert("failure_class".into(), text(class));
        fields.insert("inferred".into(), JsonValue::Bool(failure.inferred));
        if !counts.running_processes.is_empty() {
            fields.insert(
                "endedRunningCommands".into(),
                unsigned(counts.running_processes.len() as u64),
            );
        }
        if let Some(ms) = failure.reset_after_ms.filter(|_| now.is_some()) {
            fields.insert("reset_after_ms".into(), unsigned(ms));
        }
        if let Some(ms) = failure.retry_after_ms {
            fields.insert("retry_after_ms".into(), unsigned(ms));
        }
    }
    match outcome {
        Ok(turn) => {
            fields.insert("runtimeSessionId".into(), text(&turn.runtime_session_id));
            fields.insert(
                "requestMessageIds".into(),
                JsonValue::Array(
                    turn.request_message_ids
                        .iter()
                        .take(MAX_MESSAGE_IDS)
                        .map(|id| text(id))
                        .collect(),
                ),
            );
            if turn.request_message_ids.len() > MAX_MESSAGE_IDS {
                mark_truncated(
                    &mut fields,
                    "requestMessageIdsTotal",
                    turn.request_message_ids.len(),
                );
            }
            fields.insert("status".into(), text(&lower_debug(&turn.status)));
            fields.insert("ok".into(), JsonValue::Bool(turn.ok));
            fields.insert("durationMs".into(), unsigned(turn.duration_ms));
            fields.insert(
                "exitCode".into(),
                match turn.exit_code {
                    None => JsonValue::Null,
                    Some(value) => {
                        u64::try_from(value).map_or_else(|_| text(&value.to_string()), unsigned)
                    }
                },
            );
            fields.insert(
                "osErrorCode".into(),
                turn.os_error_code
                    .as_deref()
                    .map_or(JsonValue::Null, |value| JsonValue::String(code(value))),
            );
            fields.insert("turnCleanup".into(), text(cleanup_name(&turn.cleanup)));
        }
        Err(error) => {
            fields.insert("runtimeSessionId".into(), JsonValue::Null);
            fields.insert("requestMessageIds".into(), JsonValue::Array(Vec::new()));
            fields.insert("status".into(), JsonValue::Null);
            fields.insert("ok".into(), JsonValue::Bool(false));
            fields.insert("durationMs".into(), JsonValue::Null);
            fields.insert("exitCode".into(), JsonValue::Null);
            fields.insert("osErrorCode".into(), JsonValue::Null);
            attach_early_exit(&mut fields, error);
            fields.insert(
                "turnCleanup".into(),
                match error.details.get("cleanup") {
                    Some(JsonValue::String(value)) => {
                        let flat = value.to_lowercase().replace('_', "");
                        match flat.as_str() {
                            "verifiedstopped" => text("verified_stopped"),
                            "cleanupunconfirmed" => text("cleanup_unconfirmed"),
                            _ => JsonValue::Null,
                        }
                    }
                    _ => JsonValue::Null,
                },
            );
        }
    }
    record_reported_usage(&mut fields, &ids.runtime_id, usage);
    // Write the turn record atomically with its chain links: the row, one
    // entry per recorded task and the head moves commit in one transaction,
    // so no stored state has the row written but unlinked.
    bound_row(&mut fields).map_err(|error| RecordFailure::row("native-rpc", error))?;
    let body_hash = wefton_state_ports::store::ledger_chain::chain_body_hash(&fields)
        .map_err(|error| RecordFailure::row("native-rpc", error))?;
    let mut links: Vec<(&str, &str)> = Vec::new();
    for task_id in &ids.task_ids {
        if !links.iter().any(|(task, _)| task == task_id) {
            links.push((task_id.as_str(), "turn"));
        }
    }
    // The written hash marks a chained row. A turn with no task belongs to
    // no run and gets no link, so it carries no mark either.
    if !links.is_empty() {
        fields.insert("ledgerBodyHash".into(), text(&body_hash));
    }
    let row = row_id(ids, "native-rpc");
    use wefton_state_ports::store::ledger_chain::{
        CHAIN_WRITE_TRIES, ChainLink, chain_changes, chain_exhausted, chain_retry_pause,
        commit_chained_with_extra,
    };
    use wefton_state_ports::store::open_index;
    // The seat's last-turn pointer joins the same commit: admission reads
    // it keyed instead of scanning the turn history. Rebuilt from a fresh
    // read on every try, like the chain numbers.
    let seat_at = match fields.get("at") {
        Some(JsonValue::String(at)) => at.clone(),
        _ => String::new(),
    };
    let seat_model = match fields.get("tokensModel") {
        Some(JsonValue::String(model)) => Some(model.clone()),
        _ => None,
    };
    let seat_account = ids.account_label.clone().unwrap_or_default();
    let seat_extra = || {
        open_index::seat_last_changes(
            store,
            &ids.agent_id,
            &ids.runtime_id,
            &seat_account,
            &seat_at,
            &row,
            seat_model.as_deref(),
        )
        .map_err(|error| RecordFailure::row("native-rpc", error))
    };
    // The kept intent's open row joins the same commit too, so recovery
    // finds it by the message without scanning kept history.
    let open_intent = match &intent {
        Some(wefton_state_ports::store::AuditedChange::Insert { collection, record })
            if collection == crate::session_command::research_report::intent::COLLECTION =>
        {
            match record.fields.get("messageId") {
                Some(JsonValue::String(message)) => Some(open_index::insert_change(
                    open_index::KIND_TURN_INTENT,
                    message,
                    &record.id,
                    BTreeMap::from([
                        ("messageId".into(), JsonValue::String(message.clone())),
                        ("turnId".into(), JsonValue::String(record.id.clone())),
                    ]),
                )),
                _ => None,
            }
        }
        _ => None,
    };
    // A conflicting try wrote nothing (batches are atomic): rebuild from
    // fresh reads and try again, so a racing seat pointer, record row, or
    // chain head converges here instead of failing the recording.
    // Anything but a conflict fails at once.
    let build_source = || {
        store
            .get(COLLECTION, &row)
            .map_err(|error| RecordFailure::row("native-rpc", error))
            .map(|found| match found {
                Some(existing) => wefton_state_ports::store::AuditedChange::Replace {
                    collection: COLLECTION.to_string(),
                    record: wefton_state_ports::store::StoredRecord {
                        id: row.clone(),
                        version: existing.version,
                        fields: fields.clone(),
                    },
                },
                None => wefton_state_ports::store::AuditedChange::Insert {
                    collection: COLLECTION.to_string(),
                    record: wefton_state_ports::store::InsertRecord {
                        id: row.clone(),
                        fields: fields.clone(),
                    },
                },
            })
    };
    let link = ChainLink {
        kind: "turn",
        source_collection: COLLECTION,
        source_id: &row,
        body_hash: &body_hash,
    };
    if let Some(intent) = intent {
        // The chain numbers are read again while another writer takes them,
        // like `commit_chained` below: the turn row, the intent, the seat
        // pointer and the links still commit in one transaction.
        let mut committed = false;
        for attempt in 0..CHAIN_WRITE_TRIES {
            if attempt > 0 {
                chain_retry_pause(store, attempt as u32 - 1);
            }
            // A storage error after commit retries the whole record: the
            // intent (and its open row, same batch) may already be kept.
            // Kept identical rows are not written twice.
            let mut changes = vec![build_source()?];
            match &intent {
                wefton_state_ports::store::AuditedChange::Insert { collection, record } => {
                    match store.get(collection, &record.id) {
                        Ok(Some(kept)) if kept.fields == record.fields => {
                            // Kept already; only a missing open row joins.
                            if let Some(open) = open_intent.clone()
                                && let wefton_state_ports::store::AuditedChange::Insert {
                                    collection,
                                    record,
                                } = &open
                            {
                                match store.get(collection, &record.id) {
                                    Ok(None) => changes.push(open),
                                    Ok(Some(_)) => {}
                                    Err(error) => {
                                        return Err(RecordFailure::row("native-rpc", error));
                                    }
                                }
                            }
                        }
                        Ok(_) => {
                            changes.push(intent.clone());
                            changes.extend(open_intent.clone());
                        }
                        Err(error) => return Err(RecordFailure::row("native-rpc", error)),
                    }
                }
                other => changes.push(other.clone()),
            }
            changes.extend(seat_extra()?);
            let mut reads = Vec::with_capacity(links.len());
            for (task, _) in &links {
                let (chain, _, read) = chain_changes(store, task, std::slice::from_ref(&link))
                    .map_err(|error| RecordFailure::row("native-rpc", error))?;
                changes.extend(chain);
                reads.push(read);
            }
            match store.commit_batch_reading(&reads, &changes) {
                Ok(_) => {
                    committed = true;
                    break;
                }
                Err(error) if error.code == ErrorCode::Conflict => {}
                Err(error) => return Err(RecordFailure::row("native-rpc", error)),
            }
        }
        if !committed {
            return Err(RecordFailure::row("native-rpc", chain_exhausted()));
        }
    } else {
        let extra = || {
            open_index::seat_last_changes(
                store,
                &ids.agent_id,
                &ids.runtime_id,
                &seat_account,
                &seat_at,
                &row,
                seat_model.as_deref(),
            )
        };
        let mut last = None;
        for attempt in 0..CHAIN_WRITE_TRIES {
            if attempt > 0 {
                chain_retry_pause(store, attempt as u32 - 1);
            }
            let committed = commit_chained_with_extra(
                store,
                build_source()?,
                COLLECTION,
                &row,
                &body_hash,
                &links,
                &extra,
            )
            .map(|_| ());
            match committed {
                Ok(()) => return Ok(()),
                Err(error) if error.code == ErrorCode::Conflict => {
                    last = Some(error);
                }
                Err(error) => return Err(RecordFailure::row("native-rpc", error)),
            }
        }
        return Err(match last {
            Some(error) => RecordFailure::row("native-rpc", error),
            None => RecordFailure::Rows(vec!["native-rpc"]),
        });
    }
    Ok(())
}

/// Store the runtime's own reported token counters on the turn row, or
/// null counters with the explicit unknown reason when it reported none.
/// Never stores a zero for a missing count. The cache, total and model
/// fields are add-only: existing readers of `tokensIn`/`tokensOut` keep
/// working unchanged.
fn has_reported_counters(report: &&RecordedTurnUsage) -> bool {
    report.input_tokens.is_some()
        || report.output_tokens.is_some()
        || report.cache_read_tokens.is_some()
        || report.cache_write_tokens.is_some()
        || report.total_tokens.is_some()
        || report.reasoning_tokens.is_some()
}

pub(crate) fn record_reported_usage(
    fields: &mut BTreeMap<String, JsonValue>,
    runtime_id: &str,
    usage: Option<&RecordedTurnUsage>,
) {
    let reported = usage.filter(has_reported_counters);
    match reported {
        Some(report) => {
            fields.insert(
                "tokensIn".into(),
                report.input_tokens.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensOut".into(),
                report.output_tokens.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensCacheRead".into(),
                report.cache_read_tokens.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensCacheWrite".into(),
                report.cache_write_tokens.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensTotal".into(),
                report.total_tokens.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensReasoning".into(),
                report.reasoning_tokens.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensRequests".into(),
                report.requests.map_or(JsonValue::Null, unsigned),
            );
            fields.insert(
                "tokensSource".into(),
                JsonValue::String(
                    report
                        .source
                        .clone()
                        .unwrap_or_else(|| runtime_id.to_string()),
                ),
            );
            fields.insert(
                "tokensModel".into(),
                report
                    .model
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "tokensProviders".into(),
                JsonValue::Array(
                    bounded_providers(&report.providers)
                        .iter()
                        .map(provider_entry)
                        .collect(),
                ),
            );
            fields.insert("tokensReason".into(), JsonValue::String("none".into()));
        }
        None => {
            fields.insert("tokensIn".into(), JsonValue::Null);
            fields.insert("tokensOut".into(), JsonValue::Null);
            fields.insert("tokensCacheRead".into(), JsonValue::Null);
            fields.insert("tokensCacheWrite".into(), JsonValue::Null);
            fields.insert("tokensTotal".into(), JsonValue::Null);
            fields.insert("tokensReasoning".into(), JsonValue::Null);
            fields.insert("tokensRequests".into(), JsonValue::Null);
            fields.insert("tokensSource".into(), JsonValue::Null);
            fields.insert("tokensModel".into(), JsonValue::Null);
            fields.insert("tokensProviders".into(), JsonValue::Null);
            fields.insert(
                "tokensReason".into(),
                JsonValue::String(TOKENS_REASON_NOT_REPORTED.into()),
            );
        }
    }
    // The model the turn really ran with, as the program reported it,
    // is what the records and the review-by-another-vendor rule use
    // (the rule reads `model` through the recorded runs). The requested
    // model stays untouched when the program reported nothing.
    if let Some(model) = usage
        .and_then(|report| report.model.clone())
        .filter(|name| !name.trim().is_empty())
    {
        fields.insert("model".into(), text(&model));
        fields.insert("tokensModel".into(), JsonValue::String(model));
    }
}

/// The record's name of a reason a transport states in its own spelling.
fn named(reason: &str) -> &str {
    match reason {
        "IncompleteReply" => "incomplete_reply",
        "EmptyReply" => "empty_reply",
        _ => reason,
    }
}

#[cfg(test)]
mod host_turn_records_tests {
    use super::*;
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StorePort, StoredRecord, VersionedPatch,
    };

    /// More entries than a row keeps: what is over is one line for its day, so
    /// each day still adds up.
    #[test]
    fn a_days_lines_add_up_past_the_cap() {
        let lines: Vec<_> = (0..14)
            .map(|at| RecordedProviderUsage {
                provider: format!("p{at}"),
                model: "m".to_string(),
                day: Some(100 + at / 7),
                requests: 1,
                input_tokens: Some(1 << at),
                cost: (at == 13).then_some(5),
                ..Default::default()
            })
            .collect();
        let kept = bounded_providers(&lines);
        assert_eq!(kept.len(), MAX_PROVIDERS_PER_TURN + 1);
        for day in [100, 101] {
            let sum = |lines: &[RecordedProviderUsage]| {
                let of_day = lines.iter().filter(|line| line.day == Some(day));
                of_day.fold((0, 0, 0), |(requests, input, cost), line| {
                    (
                        requests + line.requests,
                        input + line.input_tokens.unwrap(),
                        cost + line.cost.unwrap_or(0),
                    )
                })
            };
            assert_eq!(sum(&kept), sum(&lines), "{day}");
        }
        assert_eq!(kept.last().unwrap().provider, "others");
    }

    #[test]
    fn reported_providers_land_in_the_turn_row() {
        let usage = RecordedTurnUsage {
            input_tokens: Some(11),
            output_tokens: Some(5),
            source: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_tokens: None,
            reasoning_tokens: None,
            requests: None,
            model: Some("mix".to_string()),
            providers: vec![
                RecordedProviderUsage {
                    provider: "a".to_string(),
                    model: "m".to_string(),
                    day: Some(20_445),
                    requests: 3,
                    input_tokens: Some(10),
                    output_tokens: Some(4),
                    ..Default::default()
                },
                RecordedProviderUsage {
                    provider: "b".to_string(),
                    model: "m".to_string(),
                    requests: 1,
                    input_tokens: Some(1),
                    output_tokens: Some(1),
                    ..Default::default()
                },
            ],
        };
        let mut fields = BTreeMap::new();
        record_reported_usage(&mut fields, "pi.pi", Some(&usage));
        let JsonValue::Array(providers) = &fields["tokensProviders"] else {
            panic!("tokensProviders is not an array: {fields:?}");
        };
        assert_eq!(providers.len(), 2);
        let JsonValue::Object(first) = &providers[0] else {
            panic!("provider entry is not an object: {providers:?}");
        };
        assert_eq!(first["provider"], JsonValue::String("a".to_string()));
        assert_eq!(
            first["requests"],
            JsonValue::Number(JsonNumber::Unsigned(3))
        );
        assert_eq!(
            first["day"],
            JsonValue::Number(JsonNumber::Unsigned(20_445))
        );
        assert!(row_bytes(&fields) <= MAX_ROW_BYTES);
        let mut absent = BTreeMap::new();
        record_reported_usage(&mut absent, "pi.pi", None);
        assert_eq!(absent["tokensProviders"], JsonValue::Null);
    }

    /// A store whose first `fail_until` batch commits lose the chain race,
    /// then applies.
    struct FailOnceChain {
        rows: std::sync::Mutex<BTreeMap<(String, String), StoredRecord>>,
        commits: std::sync::atomic::AtomicU32,
        fail_until: u32,
    }

    impl FailOnceChain {
        fn contend() -> WeftonError {
            wefton_state_ports::store::ReadRow {
                collection: "ledger-chain".to_string(),
                id: "head:task-1".to_string(),
                version: None,
            }
            .changed()
        }
    }

    #[rustfmt::skip]
    impl StorePort for FailOnceChain {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { Ok(self.rows.lock().unwrap().get(&(collection.into(), id.into())).cloned()) }
        fn list(&self, collection: &str, predicate: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { Ok(self.rows.lock().unwrap().iter().filter(|((name, _), row)| name == collection && predicate(row)).map(|(_, row)| row.clone()).collect()) }
        fn insert(&self, _: &str, _: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { panic!("unexpected insert") }
        fn update(&self, _: &str, _: &str, _: Option<u64>, _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> { panic!("unexpected update") }
        fn update_many(&self, _: &str, _: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { panic!("unexpected update_many") }
        fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { panic!("unexpected delete") }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> Result<Vec<String>, WeftonError> { panic!("unexpected prune") }
        fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { panic!("unexpected archive") }
        fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { panic!("unexpected commit_audited") }
        fn acquire_file_lock(&self, _: &std::path::Path, _: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { panic!("unexpected lock") }
        fn commit_batch_reading(&self, read: &[wefton_state_ports::store::ReadRow], changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
            // The loop pins the head its numbers came from: a chain write
            // that omits the head read is a caller bug, not contention, so
            // dropping the read set turns this test red.
            let writes_chain = changes.iter().any(|change| matches!(change, AuditedChange::Insert { collection, .. } | AuditedChange::Replace { collection, .. } if collection == "ledger-chain"));
            let pins_head = read.iter().any(|row| row.collection == "ledger-chain" && row.id.starts_with("head:"));
            if writes_chain && !pins_head {
                return Err(WeftonError { code: ErrorCode::IntegrityFailure, message: "intent commit omitted its chain head read".to_string(), details: BTreeMap::new() });
            }
            for row in read {
                let now = self.get(&row.collection, &row.id)?;
                if now.map(|now| now.version) != row.version {
                    return Err(row.changed());
                }
            }
            self.commit_batch(changes)
        }
        fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
            if self.commits.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < self.fail_until {
                return Err(Self::contend());
            }
            let mut rows = self.rows.lock().unwrap();
            for change in changes {
                match change {
                    AuditedChange::Insert { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        if rows.contains_key(&key) {
                            return Err(WeftonError { code: ErrorCode::Conflict, message: format!("{collection}/{} already exists", record.id), details: BTreeMap::new() });
                        }
                        rows.insert(key, StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() });
                    }
                    AuditedChange::Replace { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        let previous = rows.get(&key).ok_or_else(Self::contend)?;
                        if previous.version != record.version {
                            return Err(Self::contend());
                        }
                        let mut updated = record.clone();
                        updated.version += 1;
                        rows.insert(key, updated);
                    }
                    AuditedChange::Delete { .. } | AuditedChange::Fence { .. } => panic!("unexpected batch change"),
                }
            }
            Ok(DurableCommit { value: () })
        }
    }

    /// The intent path reads its lost chain number again: the first commit
    /// meets a rival's head move, the second commits the turn row, the
    /// intent and one link in one transaction.
    #[test]
    fn turn_with_intent_reads_a_lost_chain_number_again() {
        let store = FailOnceChain {
            rows: std::sync::Mutex::new(BTreeMap::new()),
            commits: std::sync::atomic::AtomicU32::new(0),
            fail_until: 1,
        };
        let ids = RunIds {
            runtime_labels: BTreeMap::new(),
            project_id: "p1".to_string(),
            agent_id: "a1".to_string(),
            run_id: "run-1".to_string(),
            session_id: "s1".to_string(),
            attempt_id: "w1".to_string(),
            runtime_id: "runtime.r".to_string(),
            account_label: None,
            model: None,
            effort: None,
            task_ids: vec!["task-1".to_string()],
        };
        let failure = WeftonError {
            code: ErrorCode::IoError,
            message: "boom".to_string(),
            details: BTreeMap::new(),
        };
        let intent = AuditedChange::Insert {
            collection: "run-intents".to_string(),
            record: InsertRecord {
                id: "intent-1".to_string(),
                fields: BTreeMap::from([(
                    "turnId".to_string(),
                    JsonValue::String("t1".to_string()),
                )]),
            },
        };
        record_turn_with_intent(
            &store,
            &ids,
            "2026-01-01T00:00:00Z",
            None,
            "t1",
            Err(&failure),
            &EventCounts::default(),
            None,
            Some(intent),
        )
        .expect("lost number is read again");
        assert_eq!(
            store.commits.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "one lost commit, one winning commit"
        );
        let rows = store.rows.lock().unwrap();
        assert_eq!(
            rows.len(),
            5,
            "turn row, intent, seat pointer, one entry, head: {rows:?}"
        );
        assert!(
            rows.contains_key(&("run-intents".to_string(), "intent-1".to_string())),
            "intent committed with the turn"
        );
        assert!(
            rows.contains_key(&(
                "open-seats".to_string(),
                wefton_state_ports::store::open_index::seat_id("a1", "runtime.r", "")
            )),
            "seat pointer committed with the turn"
        );
        assert_eq!(
            rows.keys()
                .filter(|(collection, _)| collection == "ledger-chain")
                .count(),
            2,
            "exactly one entry and the head"
        );
    }

    /// The intent path runs out of tries while a rival keeps winning: the
    /// round fails, nothing is written, and the runner's next round commits
    /// the same turn row, intent and link exactly once.
    #[test]
    fn turn_with_intent_exhausted_in_one_round_writes_in_the_next() {
        use wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES;

        let store = FailOnceChain {
            rows: std::sync::Mutex::new(BTreeMap::new()),
            commits: std::sync::atomic::AtomicU32::new(0),
            fail_until: CHAIN_WRITE_TRIES as u32,
        };
        let ids = RunIds {
            runtime_labels: BTreeMap::new(),
            project_id: "p1".to_string(),
            agent_id: "a1".to_string(),
            run_id: "run-1".to_string(),
            session_id: "s1".to_string(),
            attempt_id: "w1".to_string(),
            runtime_id: "runtime.r".to_string(),
            account_label: None,
            model: None,
            effort: None,
            task_ids: vec!["task-1".to_string()],
        };
        let failure = WeftonError {
            code: ErrorCode::IoError,
            message: "boom".to_string(),
            details: BTreeMap::new(),
        };
        let intent = || AuditedChange::Insert {
            collection: "run-intents".to_string(),
            record: InsertRecord {
                id: "intent-1".to_string(),
                fields: BTreeMap::from([(
                    "turnId".to_string(),
                    JsonValue::String("t1".to_string()),
                )]),
            },
        };
        let record = |store: &FailOnceChain| {
            record_turn_with_intent(
                store,
                &ids,
                "2026-01-01T00:00:00Z",
                None,
                "t1",
                Err(&failure),
                &EventCounts::default(),
                None,
                Some(intent()),
            )
        };
        assert!(
            record(&store).is_err(),
            "every try of the round loses its number"
        );
        assert_eq!(
            store.commits.load(std::sync::atomic::Ordering::SeqCst),
            CHAIN_WRITE_TRIES as u32,
            "all write tries run out"
        );
        assert!(
            store.rows.lock().unwrap().is_empty(),
            "the lost round wrote nothing"
        );
        record(&store).expect("the next round writes");
        let rows = store.rows.lock().unwrap();
        assert_eq!(
            rows.len(),
            5,
            "turn row, intent, seat pointer, one entry, head: {rows:?}"
        );
        assert!(
            rows.contains_key(&(
                "open-seats".to_string(),
                wefton_state_ports::store::open_index::seat_id("a1", "runtime.r", "")
            )),
            "seat pointer committed with the turn"
        );
        assert_eq!(
            rows.keys()
                .filter(|(collection, _)| collection == "ledger-chain")
                .count(),
            2,
            "exactly one entry and the head: nothing doubled"
        );
    }
}
