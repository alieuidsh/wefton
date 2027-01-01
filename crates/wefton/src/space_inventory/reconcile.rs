use super::*;

/// What one reconcile pass did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileOutcome {
    pub breaches: Vec<String>,
    pub closed: Vec<String>,
    pub killed: bool,
    /// Rule (c) of the host floor: nobody is stopped, but the launching
    /// space must wait with this reason instead of piling on.
    pub floor_wait: Option<String>,
}

/// Record breaches from the one final counter read. Scopes are fresh per
/// launch, so counters start at 0: any positive counter is a breach of the
/// whole life of the launch. Deterministic ids make a second read a no-op.
fn record_final_breaches(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    row: &wefton_state_ports::store::StoredRecord,
    sample: &wefton_process::space_observe::CgroupSample,
    actor: &str,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let mut recorded = Vec::new();
    let tree_id = row_text(row, "treeId");
    let epoch = row_number(row, "launchEpoch");
    let file = UsageFile {
        tree_id: tree_id.clone(),
        sampled_at_ms: at_ms,
        memory_current: sample.memory_current,
        memory_peak: sample.memory_peak,
        memory_max: sample.memory_max,
        cpu_used_usec: sample.cpu_used_usec,
        cpu_throttled_usec: sample.cpu_throttled_usec,
        cpu_quota: sample.cpu_quota,
        cpu_period: sample.cpu_period,
        cpu_weight: sample.cpu_weight,
        cpu_slowed: false,
        cpu_slowed_pool: false,
        pids_current: sample.pids_current,
        pids_peak: sample.pids_peak,
        pids_max: sample.pids_max,
        oom_kill: sample.oom_kill,
        pids_max_events: sample.pids_max_events,
        pids_at_cap_samples: 0,
        killed_for: None,
        limit_observed: None,
        limit_budget: None,
        cgroup: String::new(),
    };
    if sample.oom_kill.is_some_and(|count| count > 0) {
        let observed = sample
            .memory_peak
            .map(format_bytes)
            .unwrap_or_else(|| format!("oom_kill {}", sample.oom_kill.unwrap_or(0)));
        let limit = row_text(row, "memoryValue");
        let enforcement = limit_state(&scope_evidence("memory", Some(&file), at_ms));
        if record_breach_if_absent(
            state,
            project_id,
            &BreachParams {
                space_id,
                tree_id: &tree_id,
                epoch,
                resource: "memory",
                limit_value: &limit,
                unit: "bytes",
                observed_value: &observed,
                enforcement: enforcement.state,
                action: "stopped",
                detected_by: "kernel_counter",
            },
            actor,
            at_ms,
        )?
        .is_some()
        {
            recorded.push(format!("memory:{tree_id}"));
        }
    }
    if sample.pids_max_events.is_some_and(|count| count > 0) {
        let observed = sample
            .pids_peak
            .map(|peak| peak.to_string())
            .unwrap_or_else(|| sample.pids_max_events.unwrap_or(0).to_string());
        let limit = row_number(row, "processesValue").to_string();
        let unit = row_text(row, "processesUnit");
        let enforcement = limit_state(&scope_evidence("processes", Some(&file), at_ms));
        if record_breach_if_absent(
            state,
            project_id,
            &BreachParams {
                space_id,
                tree_id: &tree_id,
                epoch,
                resource: "processes",
                limit_value: &limit,
                unit: &unit,
                observed_value: &observed,
                enforcement: enforcement.state,
                action: "refused_new",
                detected_by: "kernel_counter",
            },
            actor,
            at_ms,
        )?
        .is_some()
        {
            recorded.push(format!("processes:{tree_id}"));
        }
    }
    Ok(recorded)
}

/// The one final counter read, right before the scope is removed.
/// Records every breach of the launch's whole life (counters start at 0
/// in a fresh scope) and returns the recorded tags. Also works after the
/// row closed, so a final read that lands late still records its breach;
/// deterministic ids make it idempotent.
pub fn note_kernel_counters(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    sample: &wefton_process::space_observe::CgroupSample,
    actor: &str,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let rows = launch_rows_for_space(state, project_id, space_id)?;
    let Some(row) = rows.iter().find(|row| row_text(row, "treeId") == tree_id) else {
        return Ok(Vec::new());
    };
    record_final_breaches(state, project_id, space_id, row, sample, actor, at_ms)
}

/// Finalise one launch: record breaches from the final read, then close
/// the row with those facts. When the read was not possible the row closes
/// with `breachesKnown = false`, never with a claim of no breaches.
#[allow(clippy::too_many_arguments)]
pub fn finalise_launch(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    finals: &FinalFacts,
    reason: &str,
    actor: &str,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let mut recorded = Vec::new();
    if finals.read_ok
        && let Some(sample) = &finals.sample
    {
        recorded =
            note_kernel_counters(state, project_id, space_id, tree_id, sample, actor, at_ms)?;
    }
    close_launch_row(state, project_id, space_id, tree_id, reason, at_ms, finals)?;
    Ok(recorded)
}

/// Remove a space's reconcile stop files once the victim's end has been
/// recorded with its reason. The `<id>.stop` file goes only when a breach
/// row persists the reason for the tree it names: a victim in another
/// process reads the file after its scope dies, which can land after the
/// pass that closes its row, so removing it with the row would lose the
/// reason for the victim's own failure. The lock and pending files carry
/// no reason and go with the rows.
fn remove_recorded_space_stop_files(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    data_dir: &Path,
    space_id: &str,
) -> Result<(), WeftonError> {
    let recorded = match wefton_process::space_observe::external_stop_claim(data_dir, space_id) {
        None => true,
        Some((tree, resource)) => {
            let resource = if resource == "disk_floor_unseen" {
                "disk_floor"
            } else {
                resource.as_str()
            };
            breach_rows_for_space(state, project_id, space_id)?
                .iter()
                .any(|row| row_text(row, "treeId") == tree && row_text(row, "resource") == resource)
        }
    };
    if recorded {
        wefton_process::space_observe::remove_space_stop_files(data_dir, space_id);
    } else {
        wefton_process::space_observe::remove_space_stop_side_files(data_dir, space_id);
    }
    Ok(())
}

/// Settle launch rows without storing any state. Samples are only for
/// the live view: this pass never derives breaches or enforcement from
/// them. It recovers a row for a sampled tree that has none, finalises
/// left scopes whose processes are gone (reading their counters, closing
/// the row, removing the empty scope), records a disk breach for the
/// latest launch, and closes superseded rows. A scope that cannot be
/// read closes with breaches not known.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_space(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    budget: &SpaceBudget,
    disk_root: Option<&Path>,
    now_ms: u64,
    actor: &str,
) -> Result<ReconcileOutcome, WeftonError> {
    let mut outcome = ReconcileOutcome::default();
    let mut rows = launch_rows_for_space(state, project_id, space_id)?;
    let usage = read_usage(data_dir, space_id);
    if let Some(file) = usage.as_ref()
        && !file.tree_id.is_empty()
        && !rows
            .iter()
            .any(|row| row_text(row, "treeId") == file.tree_id)
    {
        record_applied(
            state,
            project_id,
            space_id,
            &file.tree_id,
            "cgroup_scope",
            "whole_space",
            budget,
            &LaunchBaseline::default(),
            actor,
            now_ms,
        )?;
        rows = launch_rows_for_space(state, project_id, space_id)?;
    }
    if rows.is_empty() {
        remove_recorded_space_stop_files(state, project_id, data_dir, space_id)?;
        return Ok(outcome);
    }
    let disk_walk = walk_space(
        data_dir,
        project_id,
        space_id,
        disk_root,
        usage.as_ref(),
        false,
    );
    // The walk is a lower bound even mid-pass: a half pass already over
    // the budget still stops the space, so no unconfirmed filter.
    let disk = disk_walk.as_ref();
    if let Some(measured) = disk {
        wefton_process::space_disk::note_look_total(space_id, measured.total);
    }
    let last = rows.len() - 1;
    let mut open_rows = 0;
    for (index, row) in rows.iter().enumerate() {
        let tree_id = row_text(row, "treeId");
        let file = usage.as_ref().filter(|file| file.tree_id == tree_id);
        // A process can be closed before the persisted sample is relayed
        // to the books. Keep the original amounts on retry.
        if let Some((resource, observed, limit)) = file.and_then(UsageFile::disk_stop)
            && record_disk_limit_stop(
                state, project_id, space_id, &tree_id, resource, observed, limit, now_ms,
            )?
            .is_some()
        {
            outcome.breaches.push(format!("{resource}:{tree_id}"));
        }
        if row_is_closed(row) {
            continue;
        }
        open_rows += 1;
        let epoch = row_number(row, "launchEpoch");
        let row_at = row_number(row, "atMs");
        let is_latest = index == last;
        let cgroup = file.map(|f| f.cgroup.clone()).unwrap_or_default();
        let fresh = file.is_some_and(|f| usage_fresh(f, now_ms));
        // An active disk stop applies to the latest launch only.
        if is_latest && let Some(disk) = disk.as_ref() {
            // The limit counts the walked total plus the held-open blocks,
            // one sum everywhere.
            let over_bytes = budget.disk.amount > 0 && disk.total >= budget.disk.amount;
            let over_entries =
                budget.entries.amount > 0 && disk.walk.seat_entries() >= budget.entries.amount;
            if over_bytes || over_entries {
                let live = fresh
                    && !cgroup.is_empty()
                    && !wefton_process::space_observe::cgroup_procs_empty(Path::new(&cgroup));
                if live {
                    let stop = if over_bytes {
                        LimitStop::new(
                            LimitResource::Disk,
                            Some(disk.total),
                            Some(budget.disk.amount),
                        )
                    } else {
                        LimitStop::new(
                            LimitResource::Entries,
                            Some(disk.walk.seat_entries()),
                            Some(budget.entries.amount),
                        )
                    };
                    outcome.killed = wefton_process::space_observe::stop_from_reconcile(
                        data_dir,
                        space_id,
                        &tree_id,
                        Path::new(&cgroup),
                        &stop,
                        std::time::Instant::now()
                            + std::time::Duration::from_millis(
                                wefton_isolation_rules::space_budget::LAUNCH_CLEANUP_MS,
                            ),
                    );
                }
                let disk_answer = limit_state(&disk_evidence(true, true));
                if over_bytes
                    && record_breach_if_absent(
                        state,
                        project_id,
                        &BreachParams {
                            space_id,
                            tree_id: &tree_id,
                            epoch,
                            resource: "disk",
                            limit_value: &budget.disk.value,
                            unit: "bytes",
                            observed_value: &format_bytes(disk.total),
                            enforcement: disk_answer.state,
                            action: "stopped",
                            detected_by: if live { "disk_sample" } else { "reconcile" },
                        },
                        actor,
                        now_ms,
                    )?
                    .is_some()
                {
                    outcome.breaches.push(format!("disk:{tree_id}"));
                }
                if over_entries
                    && record_breach_if_absent(
                        state,
                        project_id,
                        &BreachParams {
                            space_id,
                            tree_id: &tree_id,
                            epoch,
                            resource: "disk_entries",
                            limit_value: &budget.entries.value,
                            unit: "entries",
                            observed_value: &format!("{} entries", disk.walk.seat_entries()),
                            enforcement: disk_answer.state,
                            action: "stopped",
                            detected_by: if live { "disk_sample" } else { "reconcile" },
                        },
                        actor,
                        now_ms,
                    )?
                    .is_some()
                {
                    outcome.breaches.push(format!("disk_entries:{tree_id}"));
                }
            }
        }
        let stale_window = wefton_process::space_observe::SAMPLE_PERIOD_MS
            * wefton_process::space_observe::STALE_PERIODS;
        let row_age_ms = now_ms.saturating_sub(row_at);
        if !is_latest {
            // Superseded: its scope is gone. Try a final read if it still exists.
            let finals = final_facts_for(&cgroup);
            let recorded = finalise_launch(
                state,
                project_id,
                space_id,
                &tree_id,
                &finals,
                "superseded",
                actor,
                now_ms,
            )?;
            outcome.breaches.extend(recorded);
            outcome.closed.push(row.id.clone());
            remove_empty_scope(&cgroup);
        } else if !fresh && row_age_ms > stale_window {
            // Latest tree provably gone or left behind after a crash: read
            // the left scope if it still exists, close, remove it.
            let cgroup_gone =
                cgroup.is_empty() || !Path::new(&cgroup).join("cgroup.procs").exists();
            if cgroup_gone || wefton_process::space_observe::cgroup_procs_empty(Path::new(&cgroup))
            {
                let finals = final_facts_for(&cgroup);
                let recorded = finalise_launch(
                    state,
                    project_id,
                    space_id,
                    &tree_id,
                    &finals,
                    "tree_gone",
                    actor,
                    now_ms,
                )?;
                outcome.breaches.extend(recorded);
                outcome.closed.push(row.id.clone());
                remove_empty_scope(&cgroup);
            }
        }
    }
    // The stop files go with the space's launches: once every row this
    // pass saw open is closed, the lock and pending files are removed,
    // and the stop file itself goes only once the victim's end is
    // recorded with its reason (a victim in another process may still
    // be reading it).
    if open_rows == outcome.closed.len() {
        remove_recorded_space_stop_files(state, project_id, data_dir, space_id)?;
    }
    Ok(outcome)
}

fn final_facts_for(cgroup: &str) -> FinalFacts {
    if cgroup.is_empty() || !Path::new(cgroup).is_dir() {
        return FinalFacts {
            cgroup: cgroup.to_string(),
            sample: None,
            read_ok: false,
        };
    }
    let sample = wefton_process::space_observe::sample_cgroup(Path::new(cgroup));
    let read_ok = sample.oom_kill.is_some() || sample.pids_max_events.is_some();
    FinalFacts {
        cgroup: cgroup.to_string(),
        sample: Some(sample),
        read_ok,
    }
}

fn remove_empty_scope(cgroup: &str) {
    if cgroup.is_empty() {
        return;
    }
    let path = Path::new(cgroup);
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".scope"))
        && wefton_process::space_observe::cgroup_procs_empty(path)
    {
        let _ = std::fs::remove_dir(path);
    }
}
