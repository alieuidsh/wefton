use super::*;

/// One applied resource. `enforcement` is the limit state answered at the
/// moment of the question, `reason` its stable reason token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedResource {
    pub value: String,
    pub amount: u64,
    pub unit: String,
    pub enforcement: String,
    pub reason: String,
}

/// The applied section of one space: `applied` (an open launch), `closed`
/// (the last launch ended), `unknown` (a launch was recorded but its limits
/// were never read back from the running scope), or `not_applied` (no
/// launch was ever recorded; fail-closed, hence the fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedView {
    pub status: String,
    pub tree_id: Option<String>,
    pub epoch: Option<u64>,
    pub mechanism: Option<String>,
    pub container_ref: Option<String>,
    pub coverage: Option<String>,
    pub fallback: String,
    pub memory: Option<AppliedResource>,
    pub cpu_quota_bp: Option<u64>,
    /// The weight the launch recorded: what the scope carries when no
    /// per-scope quota applies. The live budget may resolve differently
    /// on another machine; the applied line names what the scope got.
    pub cpu_weight: Option<u32>,
    pub cpu_enforcement: Option<String>,
    pub cpu_reason: Option<String>,
    pub processes: Option<AppliedResource>,
    pub disk: Option<AppliedResource>,
    pub entries: Option<AppliedResource>,
    pub launch_timeout_ms: Option<u64>,
    pub turn_deadline_ms: Option<u64>,
    /// For a closed launch: whether the final counter read succeeded.
    pub breaches_known: Option<bool>,
    /// Stored final peaks of a closed launch: what the last turn used at
    /// most. `None` for rows that predate peak storage and for open rows.
    pub final_memory_peak: Option<u64>,
    pub final_pids_peak: Option<u64>,
    pub final_cpu_used_usec: Option<u64>,
}

/// Live counters: `recorded`, `stale` (values withheld), `unconfirmed`
/// (present but unparsable), or `not_measured` (no sample yet).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveKindUsage {
    pub allocated: u64,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveDisk {
    pub total_allocated: u64,
    /// Allocated bytes held open without a name by the scope's own
    /// processes: counted in the total above, shown as `of it N held open`.
    pub held_open_bytes: u64,
    pub held_open_partial: bool,
    pub total_logical: u64,
    pub entries: u64,
    pub kept_entries: u64,
    pub kept_cache_bytes: u64,
    /// The kept folder's own entry cap (setting
    /// `retention.build_cache_project_entries`, else the default).
    pub kept_entries_cap: u64,
    pub by_kind: BTreeMap<String, LiveKindUsage>,
    pub unreadable_entries: u64,
    pub links_skipped: u64,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveView {
    pub status: String,
    pub sampled_at_ms: Option<u64>,
    pub age_ms: Option<u64>,
    pub memory_current: Option<u64>,
    pub memory_peak: Option<u64>,
    pub cpu_used_usec: Option<u64>,
    pub cpu_throttled_usec: Option<u64>,
    pub cpu_slowed: bool,
    pub cpu_slowed_pool: bool,
    pub pids_current: Option<u64>,
    pub pids_peak: Option<u64>,
    pub at_cap_memory: bool,
    pub at_cap_processes: bool,
    pub disk: Option<LiveDisk>,
    pub disk_status: String,
    /// Whole percent of the disk budget now used (`None` when unmeasured
    /// or the budget is zero).
    pub disk_pct: Option<u64>,
    /// True once use reaches [`DISK_WARN_PCT`] of the disk budget.
    pub disk_near_budget: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreachView {
    pub id: String,
    pub resource: String,
    pub limit_value: String,
    pub unit: String,
    pub observed_value: String,
    pub enforcement: String,
    pub action: String,
    pub detected_by: String,
    pub at_ms: u64,
}

/// The last agent turn of a space: the last launch row that is not a
/// check row, plus the breaches recorded for its tree. What the spaces view
/// says about the last turn after it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTurnView {
    pub tree_id: String,
    pub epoch: u64,
    pub closed: bool,
    pub memory_value: String,
    pub processes_value: u64,
    pub processes_unit: String,
    pub cpu_quota_bp: u64,
    pub disk_value: String,
    pub memory_peak: Option<u64>,
    pub pids_peak: Option<u64>,
    /// Breaches recorded for this tree (untruncated count).
    pub breaches: u64,
    /// Whether the final counter read succeeded (`None` while open).
    pub breaches_known: Option<bool>,
    /// Newest breach of this tree, when there is one.
    pub latest_breach_at_ms: Option<u64>,
    /// Resource and action of the newest breach, when there is one. An
    /// action of `stopped` means the turn ended on this breach.
    pub latest_breach_resource: Option<String>,
    pub latest_breach_action: Option<String>,
}

/// One space of the inventory.
pub struct InventorySpace {
    pub space_id: String,
    pub role: String,
    pub worktree: Option<String>,
    pub budget: SpaceBudget,
    /// `running` (a fresh sample), `idle` (nothing runs now), `never_started`
    /// (no launch since the limits update), or `unknown` (a stale sample of
    /// a possibly live tree, a launch without any sample, or a sample
    /// without a launch row).
    pub state: String,
    pub applied: AppliedView,
    pub live: LiveView,
    pub last_turn: Option<LastTurnView>,
    pub breaches: Vec<BreachView>,
    pub breaches_truncated: bool,
    pub pending_next_launch: bool,
}

/// The applied section of the latest launch row: the one computed view.
/// Status, container reference and every enforcement word are computed at
/// the moment of the question from the row plus the newest observation of
/// the same launch (matching tree id). No observation yet reads as not
/// known yet. A closed row answers from its final read-back facts.
fn applied_view(
    rows: &[wefton_state_ports::store::StoredRecord],
    usage: Option<&UsageFile>,
    disk_walk: Option<&wefton_process::space_disk::DiskUsage>,
    now_ms: u64,
) -> AppliedView {
    let none = || AppliedView {
        status: "not_applied".to_string(),
        tree_id: None,
        epoch: None,
        mechanism: None,
        container_ref: None,
        coverage: None,
        fallback: "launch_refused".to_string(),
        memory: None,
        cpu_quota_bp: None,
        cpu_weight: None,
        cpu_enforcement: None,
        cpu_reason: None,
        processes: None,
        disk: None,
        entries: None,
        launch_timeout_ms: None,
        turn_deadline_ms: None,
        breaches_known: None,
        final_memory_peak: None,
        final_pids_peak: None,
        final_cpu_used_usec: None,
    };
    let Some(row) = rows.last() else {
        return none();
    };
    let closed = row_is_closed(row);
    let file = usage.filter(|file| file.tree_id == row_text(row, "treeId"));
    let status = if closed {
        "closed".to_string()
    } else if file.is_some() {
        "applied".to_string()
    } else {
        "unknown".to_string()
    };
    let breaches_known = if closed {
        match row.fields.get("breachesKnown") {
            Some(JsonValue::Bool(value)) => Some(*value),
            _ => Some(false),
        }
    } else {
        None
    };
    let final_evidence = |resource: &'static str| -> LimitEvidence {
        let (limit, observed) = match resource {
            "memory" => (
                row.fields.get("finalMemoryMax").and_then(|v| {
                    if let JsonValue::Number(JsonNumber::Unsigned(n)) = v {
                        Some(*n)
                    } else {
                        None
                    }
                }),
                row.fields.contains_key("finalMemoryCurrent"),
            ),
            "cpu" => (
                row.fields.get("finalCpuQuota").and_then(|v| {
                    if let JsonValue::Number(JsonNumber::Unsigned(n)) = v {
                        Some(*n)
                    } else {
                        None
                    }
                }),
                row.fields.contains_key("finalCpuUsedUsec")
                    || row.fields.contains_key("finalCpuPeriod")
                    || row.fields.contains_key("finalMemoryCurrent"),
            ),
            "processes" => (
                row.fields.get("finalPidsMax").and_then(|v| {
                    if let JsonValue::Number(JsonNumber::Unsigned(n)) = v {
                        Some(*n)
                    } else {
                        None
                    }
                }),
                row.fields.contains_key("finalPidsCurrent"),
            ),
            _ => (None, false),
        };
        // Closed rows answer from final facts as read at close time.
        LimitEvidence {
            resource,
            limit,
            sample_age_ms: Some(0),
            observed,
        }
    };
    let answer = |resource: &'static str| -> (String, String) {
        let evidence = if closed {
            final_evidence(resource)
        } else {
            scope_evidence(resource, file, now_ms)
        };
        let answer = limit_state(&evidence);
        (answer.state.to_string(), answer.reason.to_string())
    };
    let disk_answer: (String, String) = {
        let answer = match disk_walk {
            Some(walk) => limit_state(&disk_evidence(
                true,
                walk.status != wefton_process::space_disk::DiskStatus::Unconfirmed,
            )),
            None => limit_state(&disk_evidence(false, false)),
        };
        (answer.state.to_string(), answer.reason.to_string())
    };
    let memory = answer("memory");
    let scope_quota = if closed {
        row_number_opt(row, "finalCpuQuota")
    } else {
        file.and_then(|file| file.cpu_quota)
    };
    let period = if closed {
        row_number_opt(row, "finalCpuPeriod")
    } else {
        file.and_then(|file| file.cpu_period)
    };
    let mut cpu = answer("cpu");
    // A measured period with no numeric quota is the kernel's "max" state.
    // Usage counters alone can also come from a scope with no CPU controller.
    let measured_weight = if closed {
        row_number_opt(row, "finalCpuWeight")
    } else {
        file.and_then(|file| file.cpu_weight)
    };
    let cpu_weight = measured_weight
        .filter(|&weight| {
            period.is_some()
                && (1..100).contains(&weight)
                && row_number_opt(row, "cpuWeight") == Some(weight)
        })
        .and_then(|weight| u32::try_from(weight).ok());
    if scope_quota.is_none() && cpu.0 == "sampled" && cpu_weight.is_some() {
        cpu = ("shared".into(), "shared_cpu_pool".into());
    }
    let processes = answer("processes");
    let container_ref = if closed {
        let value = row_text(row, "finalCgroup");
        if value.is_empty() { None } else { Some(value) }
    } else {
        file.map(|f| f.cgroup.clone()).filter(|c| !c.is_empty())
    };
    AppliedView {
        status,
        tree_id: Some(row_text(row, "treeId")),
        epoch: Some(row_number(row, "launchEpoch")),
        mechanism: Some(row_text(row, "mechanism")),
        container_ref,
        coverage: Some(row_text(row, "coverage")),
        fallback: "none".to_string(),
        memory: Some(AppliedResource {
            value: row_text(row, "memoryValue"),
            amount: row_number(row, "memoryBytes"),
            unit: "bytes".to_string(),
            enforcement: memory.0,
            reason: memory.1,
        }),
        cpu_quota_bp: scope_quota
            .zip(period)
            .filter(|&(_, period)| period > 0)
            .map(|(quota, period)| quota.saturating_mul(10_000) / period),
        cpu_weight,
        cpu_enforcement: Some(cpu.0),
        cpu_reason: Some(cpu.1),
        processes: Some(AppliedResource {
            value: row_number(row, "processesValue").to_string(),
            amount: row_number(row, "processesValue"),
            unit: row_text(row, "processesUnit"),
            enforcement: processes.0,
            reason: processes.1,
        }),
        disk: Some(AppliedResource {
            value: row_text(row, "diskValue"),
            amount: row_number(row, "diskBytes"),
            unit: "bytes".to_string(),
            enforcement: disk_answer.0.clone(),
            reason: disk_answer.1.clone(),
        }),
        entries: Some(AppliedResource {
            value: row_text(row, "entriesValue"),
            amount: row_number(row, "entriesLimit"),
            unit: "entries".to_string(),
            enforcement: disk_answer.0,
            reason: disk_answer.1,
        }),
        launch_timeout_ms: Some(row_number(row, "launchTimeoutMs")),
        turn_deadline_ms: Some(row_number(row, "turnDeadlineMs")),
        breaches_known,
        final_memory_peak: row_number_opt(row, "finalMemoryPeak"),
        final_pids_peak: row_number_opt(row, "finalPidsPeak"),
        final_cpu_used_usec: row_number_opt(row, "finalCpuUsedUsec"),
    }
}

#[allow(clippy::too_many_arguments)]
fn live_view(
    data_dir: &Path,
    space_id: &str,
    usage: Option<&UsageFile>,
    disk_walk: Option<&wefton_process::space_disk::MeasuredSpace>,
    budget: &SpaceBudget,
    applied_memory: Option<u64>,
    applied_disk: Option<u64>,
    kept_entries_cap: u64,
    now_ms: u64,
) -> LiveView {
    let stale_after = wefton_process::space_observe::SAMPLE_PERIOD_MS
        * wefton_process::space_observe::STALE_PERIODS;
    // `seen` carries the sample time even when stale; `fresh` carries live
    // counter values only. Stale values stay withheld, but their age shows.
    let (status, seen, fresh) = match usage.as_ref() {
        None => {
            let missing = wefton_process::space_observe::usage_path(data_dir, space_id)
                .is_none_or(|path| !path.exists());
            if missing {
                ("not_measured", None, None)
            } else {
                ("unconfirmed", None, None)
            }
        }
        Some(file) => {
            let age = now_ms.saturating_sub(file.sampled_at_ms);
            if age <= stale_after {
                (
                    "recorded",
                    Some((file.sampled_at_ms, age)),
                    Some((file, age)),
                )
            } else {
                ("stale", Some((file.sampled_at_ms, age)), None)
            }
        }
    };
    // Disk is sampled live at read time (a read-only walk writes nothing);
    // the walk ran once up front and is shared with the applied section.
    // The total counts the walked sum plus the held-open blocks.
    let disk_status = match disk_walk.as_ref() {
        None => "not_measured".to_string(),
        Some(measured)
            if measured.walk.status == wefton_process::space_disk::DiskStatus::Unconfirmed =>
        {
            "unconfirmed".to_string()
        }
        Some(measured) if measured.walk.exact && !measured.held_open_partial => {
            "recorded".to_string()
        }
        Some(_) => "partial".to_string(),
    };
    // An unfinished pass shows its lower bound (the render says it is
    // still counting); only a missing walk shows nothing.
    let disk = disk_walk.map(|measured| {
        let walk = &measured.walk;
        LiveDisk {
            total_allocated: measured.total,
            held_open_bytes: measured.held_open,
            held_open_partial: measured.held_open_partial,
            total_logical: walk.total_logical.saturating_sub(
                walk.by_kind
                    .get(wefton_process::space_disk::KIND_KEPT_BUILDS)
                    .map_or(0, |usage| usage.logical),
            ),
            entries: walk.seat_entries(),
            kept_entries: walk.kept_entries,
            kept_cache_bytes: walk.kept_charge,
            kept_entries_cap,
            by_kind: walk
                .by_kind
                .iter()
                .map(|(kind, usage)| {
                    (
                        kind.clone(),
                        LiveKindUsage {
                            allocated: usage.allocated,
                            partial: usage.partial,
                        },
                    )
                })
                .collect(),
            unreadable_entries: walk.unreadable_entries,
            links_skipped: walk.links_skipped,
            status: disk_status.clone(),
        }
    });
    let (memory, peak, cpu_used, cpu_throttled, pids, pids_peak) = match fresh {
        Some((file, _)) => (
            file.memory_current,
            file.memory_peak,
            file.cpu_used_usec,
            file.cpu_throttled_usec,
            file.pids_current,
            file.pids_peak,
        ),
        None => (None, None, None, None, None, None),
    };
    // At-cap compares against the running tree's cap (the applied row),
    // not the configured value: a mid-turn `limits set` does not move the
    // cgroup cap. Without an applied row the configured value stands in.
    let cap = applied_memory
        .filter(|amount| *amount > 0)
        .unwrap_or(budget.memory.amount);
    // The disk warning compares against the same effective cap: the
    // running tree's budget, else the configured one.
    let disk_cap = applied_disk
        .filter(|amount| *amount > 0)
        .unwrap_or(budget.disk.amount);
    let disk_total = disk.as_ref().map(|live| live.total_allocated);
    let disk_pct = match (disk_total, disk_cap) {
        _ if disk.as_ref().is_some_and(|live| live.held_open_partial) => None,
        (Some(total), cap) if cap > 0 => {
            Some((total as u128 * 100 / cap as u128).min(u128::from(u64::MAX)) as u64)
        }
        _ => None,
    };
    let disk_near_budget = match (disk_total, disk_cap) {
        (Some(total), cap) => {
            cap > 0 && (total as u128) * 100 >= (cap as u128) * (DISK_WARN_PCT as u128)
        }
        _ => false,
    };
    LiveView {
        status: status.to_string(),
        sampled_at_ms: seen.map(|(at, _)| at),
        age_ms: seen.map(|(_, age)| age),
        memory_current: memory,
        memory_peak: peak,
        cpu_used_usec: cpu_used,
        cpu_throttled_usec: cpu_throttled,
        cpu_slowed: fresh.is_some_and(|(file, _)| file.cpu_slowed),
        cpu_slowed_pool: fresh.is_some_and(|(file, _)| file.cpu_slowed_pool),
        pids_current: pids,
        pids_peak,
        at_cap_memory: memory
            .is_some_and(|current| cap > 0 && (current as u128) * 100 >= (cap as u128) * 99),
        at_cap_processes: match (pids, usage.as_ref().and_then(|file| file.pids_max)) {
            (Some(current), Some(max)) => max > 0 && current >= max,
            _ => false,
        },
        disk,
        disk_status,
        disk_pct,
        disk_near_budget,
    }
}

/// Build one space view. Pure read: no store row, no audit record, no signal.
#[allow(clippy::too_many_arguments)]
pub fn space_view(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    role: &str,
    worktree: Option<&str>,
    stored_limits: &JsonValue,
    sandbox: Option<&wefton_isolation_rules::iso_policy::SandboxPolicy>,
    now_ms: u64,
) -> Result<InventorySpace, WeftonError> {
    let host = wefton_isolation_rules::space_budget::HostCaps {
        windows: cfg!(windows),
        ..wefton_isolation_rules::space_budget::HostCaps::linux()
    };
    let review_builds = review_builds_for(state, project_id, role);
    let budget = wefton_isolation_rules::space_budget::resolve_with(
        stored_limits,
        sandbox,
        role,
        &host,
        &wefton_isolation_rules::space_budget::ResolveOpts {
            review_builds,
            is_check: false,
        },
    )?;
    let launches = launch_rows_for_space(state, project_id, space_id)?;
    // One usage read and one disk measure per view; both are pure reads,
    // and both sections share them so text and JSON answer from the same
    // facts. The measure counts the walked total plus the held-open blocks.
    let usage = read_usage(data_dir, space_id);
    let measured = walk_space(
        data_dir,
        project_id,
        space_id,
        worktree.map(Path::new),
        usage.as_ref().filter(|file| {
            !launches
                .iter()
                .any(|row| row_is_closed(row) && row_text(row, "treeId") == file.tree_id)
        }),
        true,
    );
    let applied = applied_view(
        &launches,
        usage.as_ref(),
        measured.as_ref().map(|measured| &measured.walk),
        now_ms,
    );
    let applied_memory = applied.memory.as_ref().map(|memory| memory.amount);
    let applied_disk = applied.disk.as_ref().map(|disk| disk.amount);
    // The kept folder's own entry cap, from the same retention
    // resolver and setting the running watch enforces. Off Linux
    // there is no kept slot, so the cap never renders.
    #[cfg(target_os = "linux")]
    let kept_entries_cap = wefton_policy_rules::policy_limits::retention_limits_of(stored_limits)
        .ok()
        .and_then(|retention| {
            wefton_policy_rules::policy_limits::cargo_cache_settings(&retention).2
        })
        .unwrap_or(wefton_host_state::cargo_targets::DEFAULT_PROJECT_ENTRIES);
    #[cfg(not(target_os = "linux"))]
    let kept_entries_cap = 0;
    let live = live_view(
        data_dir,
        space_id,
        usage.as_ref(),
        measured.as_ref(),
        &budget,
        applied_memory,
        applied_disk,
        kept_entries_cap,
        now_ms,
    );
    // A final sample can stay fresh after closure. Keep the measurements
    // but never use them to resurrect a closed tree or a previous launch.
    let open_tree_dead = launches.last().is_some_and(|row| {
        if row_is_closed(row) {
            return false;
        }
        let file = usage
            .as_ref()
            .filter(|file| file.tree_id == row_text(row, "treeId"));
        file.is_some_and(|file| {
            !file.cgroup.is_empty()
                && wefton_process::space_observe::cgroup_procs_empty(Path::new(&file.cgroup))
        })
    });
    let state_text = if applied.status == "closed" || open_tree_dead {
        "idle"
    } else if live.status == "recorded" && (launches.is_empty() || applied.status == "applied") {
        "running"
    } else if launches.is_empty() {
        if usage.is_some() {
            "unknown"
        } else {
            "never_started"
        }
    } else {
        "unknown"
    };
    let all_breaches = breach_rows_for_space(state, project_id, space_id)?;
    // The last agent turn: the last row that is not a check row. Checks
    // share the space's rows but are not turns.
    let last_turn = launches
        .iter()
        .rev()
        .find(|row| !row_text(row, "treeId").starts_with("check-"))
        .map(|row| {
            let tree_id = row_text(row, "treeId");
            let tree_breaches: Vec<&wefton_state_ports::store::StoredRecord> = all_breaches
                .iter()
                .filter(|breach| row_text(breach, "treeId") == tree_id)
                .collect();
            let closed = row_is_closed(row);
            LastTurnView {
                tree_id,
                epoch: row_number(row, "launchEpoch"),
                closed,
                memory_value: row_text(row, "memoryValue"),
                processes_value: row_number(row, "processesValue"),
                processes_unit: row_text(row, "processesUnit"),
                cpu_quota_bp: row_number(row, "cpuQuotaBp"),
                disk_value: row_text(row, "diskValue"),
                memory_peak: row_number_opt(row, "finalMemoryPeak"),
                pids_peak: row_number_opt(row, "finalPidsPeak"),
                breaches: tree_breaches.len() as u64,
                breaches_known: if closed {
                    match row.fields.get("breachesKnown") {
                        Some(JsonValue::Bool(value)) => Some(*value),
                        _ => Some(false),
                    }
                } else {
                    None
                },
                // Breach rows arrive newest first.
                latest_breach_at_ms: tree_breaches
                    .first()
                    .map(|breach| row_number(breach, "atMs")),
                latest_breach_resource: tree_breaches
                    .first()
                    .map(|breach| row_text(breach, "resource"))
                    .filter(|resource| !resource.is_empty()),
                latest_breach_action: tree_breaches
                    .first()
                    .map(|breach| row_text(breach, "action"))
                    .filter(|action| !action.is_empty()),
            }
        });
    let breaches_truncated = all_breaches.len() > MAX_BREACHES_SHOWN;
    let breaches = all_breaches
        .into_iter()
        .take(MAX_BREACHES_SHOWN)
        .map(|row| BreachView {
            id: row.id.clone(),
            resource: row_text(&row, "resource"),
            limit_value: row_text(&row, "limitValue"),
            unit: row_text(&row, "unit"),
            observed_value: row_text(&row, "observedValue"),
            enforcement: row_text(&row, "enforcement"),
            action: row_text(&row, "action"),
            detected_by: row_text(&row, "detectedBy"),
            at_ms: row_number(&row, "atMs"),
        })
        .collect();
    // Configured limits differ from the limits the live launch was
    // started with. Needs no observation and no stored status. A check may
    // ask for less than the space is allowed: that is no pending change.
    let check_is_last = launches
        .last()
        .is_some_and(|row| row_text(row, "treeId").starts_with("check-"));
    // The CPU comparison uses what the launch really sets on the scope
    // (the cap, else the role's own quota for an unshared role, else
    // nothing): comparing with the cap alone reports a change pending
    // for every unshared role for ever. Other systems' launches set no
    // cgroup quota, so they keep the stored cap comparison.
    #[cfg(target_os = "linux")]
    let expected_cpu_quota_bp =
        wefton_isolation_rules::space_budget::expected_scope_quota_bp(&budget);
    #[cfg(not(target_os = "linux"))]
    let expected_cpu_quota_bp = budget.cpu_scope_cap_bp;
    let pending_next_launch = !check_is_last
        && applied.status != "closed"
        && applied.status != "not_applied"
        && (applied
            .memory
            .as_ref()
            .is_some_and(|memory| memory.amount != budget.memory.amount)
            || applied.cpu_quota_bp != expected_cpu_quota_bp
            || applied
                .processes
                .as_ref()
                .is_some_and(|pids| pids.amount != budget.processes.amount)
            || applied
                .disk
                .as_ref()
                .is_some_and(|disk| disk.amount != budget.disk.amount));
    Ok(InventorySpace {
        space_id: space_id.to_string(),
        role: role.to_string(),
        worktree: worktree.map(str::to_string),
        budget,
        state: state_text.to_string(),
        applied,
        live,
        last_turn,
        breaches,
        breaches_truncated,
        pending_next_launch,
    })
}
