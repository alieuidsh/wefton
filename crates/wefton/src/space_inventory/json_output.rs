use super::*;

fn opt_num(value: Option<u64>) -> JsonValue {
    match value {
        Some(n) => num(n),
        None => JsonValue::Null,
    }
}

fn opt_text(value: Option<&str>) -> JsonValue {
    match value {
        Some(text) => JsonValue::String(text.to_string()),
        None => JsonValue::Null,
    }
}

fn applied_json(resource: &AppliedResource) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("value".into(), text(&resource.value)),
        ("amount".into(), num(resource.amount)),
        ("unit".into(), text(&resource.unit)),
        ("enforcement".into(), text(&resource.enforcement)),
        ("reason".into(), text(&resource.reason)),
    ]))
}

/// The JSON form of the inventory, with values and tokens identical to text.
pub fn render_json(project_id: &str, spaces: &[InventorySpace]) -> JsonValue {
    let spaces: Vec<JsonValue> = spaces
        .iter()
        .map(|space| {
            let applied = &space.applied;
            let live = &space.live;
            let configured = JsonValue::Object(BTreeMap::from([
                (
                    "memory".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.memory.value)),
                        ("bytes".into(), num(space.budget.memory.amount)),
                        ("source".into(), text(space.budget.memory.source)),
                    ])),
                ),
                (
                    "cpu".into(),
                    JsonValue::Object(BTreeMap::from([
                        (
                            "cores".into(),
                            JsonValue::Number(JsonNumber::Float(space.budget.cpu_cores)),
                        ),
                        ("quotaBp".into(), opt_num(space.budget.cpu_scope_cap_bp)),
                        (
                            "poolQuotaBp".into(),
                            opt_num(space.budget.cpu_shared.then_some(space.budget.cpu_quota_bp)),
                        ),
                        (
                            "weight".into(),
                            opt_num(
                                space
                                    .budget
                                    .cpu_shared
                                    .then_some(u64::from(space.budget.cpu_weight)),
                            ),
                        ),
                        ("machineBp".into(), num(space.budget.cpu_machine_bp)),
                        ("source".into(), text(space.budget.cpu_source)),
                        (
                            "poolCores".into(),
                            JsonValue::Number(JsonNumber::Float(space.budget.cpu_pool_cores)),
                        ),
                        (
                            "clampedFromBp".into(),
                            opt_num(space.budget.cpu_clamped_from),
                        ),
                        ("scopeCapBp".into(), opt_num(space.budget.cpu_scope_cap_bp)),
                        (
                            "scopeCapWithPoolBp".into(),
                            opt_num(space.budget.cpu_scope_cap_bp.map(|cap| {
                                if space.budget.cpu_shared {
                                    cap.min(space.budget.cpu_quota_bp)
                                } else {
                                    cap
                                }
                            })),
                        ),
                    ])),
                ),
                (
                    "processes".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), num(space.budget.processes.amount)),
                        ("unit".into(), text(space.budget.processes.unit)),
                        ("source".into(), text(space.budget.processes.source)),
                        (
                            "clampedFrom".into(),
                            opt_text(space.budget.processes.clamped_from.as_deref()),
                        ),
                    ])),
                ),
                (
                    "disk".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.disk.value)),
                        ("bytes".into(), num(space.budget.disk.amount)),
                        ("source".into(), text(space.budget.disk.source)),
                    ])),
                ),
                (
                    "entries".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.entries.value)),
                        ("count".into(), num(space.budget.entries.amount)),
                        ("source".into(), text(space.budget.entries.source)),
                    ])),
                ),
                (
                    "cargoHome".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.cargo_home.value)),
                        ("bytes".into(), num(space.budget.cargo_home.amount)),
                        ("source".into(), text(space.budget.cargo_home.source)),
                        (
                            "clampedFrom".into(),
                            opt_text(space.budget.cargo_home.clamped_from.as_deref()),
                        ),
                    ])),
                ),
                (
                    "launchTimeoutMs".into(),
                    num(space.budget.launch_timeout_ms),
                ),
                ("turnDeadlineMs".into(), num(space.budget.turn_deadline_ms)),
            ]));
            let applied_json = JsonValue::Object(BTreeMap::from([
                ("status".into(), text(&applied.status)),
                ("treeId".into(), opt_text(applied.tree_id.as_deref())),
                (
                    "epoch".into(),
                    applied.epoch.map(num).unwrap_or(JsonValue::Null),
                ),
                ("mechanism".into(), opt_text(applied.mechanism.as_deref())),
                (
                    "containerRef".into(),
                    opt_text(applied.container_ref.as_deref()),
                ),
                ("coverage".into(), opt_text(applied.coverage.as_deref())),
                ("fallback".into(), text(&applied.fallback)),
                (
                    "memory".into(),
                    applied
                        .memory
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "cpuQuotaBp".into(),
                    applied.cpu_quota_bp.map(num).unwrap_or(JsonValue::Null),
                ),
                (
                    "cpuEnforcement".into(),
                    opt_text(applied.cpu_enforcement.as_deref()),
                ),
                ("cpuReason".into(), opt_text(applied.cpu_reason.as_deref())),
                (
                    "processes".into(),
                    applied
                        .processes
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "disk".into(),
                    applied
                        .disk
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "entries".into(),
                    applied
                        .entries
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "launchTimeoutMs".into(),
                    applied
                        .launch_timeout_ms
                        .map(num)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "turnDeadlineMs".into(),
                    applied.turn_deadline_ms.map(num).unwrap_or(JsonValue::Null),
                ),
                (
                    "breachesKnown".into(),
                    applied
                        .breaches_known
                        .map(JsonValue::Bool)
                        .unwrap_or(JsonValue::Null),
                ),
                ("finalMemoryPeak".into(), opt_num(applied.final_memory_peak)),
                ("finalPidsPeak".into(), opt_num(applied.final_pids_peak)),
                (
                    "finalCpuUsedUsec".into(),
                    opt_num(applied.final_cpu_used_usec),
                ),
            ]));
            let live_json = JsonValue::Object(BTreeMap::from([
                ("status".into(), text(&live.status)),
                ("sampledAtMs".into(), opt_num(live.sampled_at_ms)),
                ("ageMs".into(), opt_num(live.age_ms)),
                ("memoryCurrent".into(), opt_num(live.memory_current)),
                ("memoryPeak".into(), opt_num(live.memory_peak)),
                ("cpuUsedUsec".into(), opt_num(live.cpu_used_usec)),
                ("cpuThrottledUsec".into(), opt_num(live.cpu_throttled_usec)),
                ("cpuSlowed".into(), JsonValue::Bool(live.cpu_slowed)),
                (
                    "cpuSlowedPool".into(),
                    JsonValue::Bool(live.cpu_slowed_pool),
                ),
                ("pidsCurrent".into(), opt_num(live.pids_current)),
                ("pidsPeak".into(), opt_num(live.pids_peak)),
                ("atCapMemory".into(), JsonValue::Bool(live.at_cap_memory)),
                (
                    "atCapProcesses".into(),
                    JsonValue::Bool(live.at_cap_processes),
                ),
                (
                    "disk".into(),
                    live.disk
                        .as_ref()
                        .map(|disk| {
                            JsonValue::Object(BTreeMap::from([
                                (
                                    "totalAllocated".into(),
                                    if disk.status == "partial" && disk.total_allocated == 0 {
                                        JsonValue::Null
                                    } else {
                                        num(disk.total_allocated)
                                    },
                                ),
                                (
                                    "heldOpenBytes".into(),
                                    opt_num(
                                        (!disk.held_open_partial || disk.held_open_bytes > 0)
                                            .then_some(disk.held_open_bytes),
                                    ),
                                ),
                                (
                                    "heldOpenPartial".into(),
                                    JsonValue::Bool(disk.held_open_partial),
                                ),
                                ("totalLogical".into(), num(disk.total_logical)),
                                ("entries".into(), num(disk.entries)),
                                ("keptBuildEntries".into(), num(disk.kept_entries)),
                                ("keptBuildCacheBytes".into(), num(disk.kept_cache_bytes)),
                                ("keptBuildEntriesCap".into(), num(disk.kept_entries_cap)),
                                (
                                    "byKind".into(),
                                    JsonValue::Object(
                                        disk.by_kind
                                            .iter()
                                            .map(|(kind, usage)| {
                                                (
                                                    kind.clone(),
                                                    JsonValue::Object(BTreeMap::from([
                                                        (
                                                            "allocated".into(),
                                                            if usage.partial && usage.allocated == 0
                                                            {
                                                                JsonValue::Null
                                                            } else {
                                                                num(usage.allocated)
                                                            },
                                                        ),
                                                        (
                                                            "partial".into(),
                                                            JsonValue::Bool(usage.partial),
                                                        ),
                                                    ])),
                                                )
                                            })
                                            .collect(),
                                    ),
                                ),
                                ("unreadableEntries".into(), num(disk.unreadable_entries)),
                                ("linksSkipped".into(), num(disk.links_skipped)),
                                ("status".into(), text(&disk.status)),
                            ]))
                        })
                        .unwrap_or(JsonValue::Null),
                ),
                ("diskStatus".into(), text(&live.disk_status)),
                ("diskPct".into(), opt_num(live.disk_pct)),
                (
                    "diskNearBudget".into(),
                    JsonValue::Bool(live.disk_near_budget),
                ),
            ]));
            let inspect = inspect_command(&space.space_id);
            let breaches: Vec<JsonValue> = space
                .breaches
                .iter()
                .map(|breach| {
                    JsonValue::Object(BTreeMap::from([
                        ("id".into(), text(&breach.id)),
                        ("resource".into(), text(&breach.resource)),
                        ("limitValue".into(), text(&breach.limit_value)),
                        ("unit".into(), text(&breach.unit)),
                        ("observedValue".into(), text(&breach.observed_value)),
                        ("enforcement".into(), text(&breach.enforcement)),
                        ("action".into(), text(&breach.action)),
                        ("detectedBy".into(), text(&breach.detected_by)),
                        ("atMs".into(), num(breach.at_ms)),
                        ("inspectCommand".into(), text(&inspect)),
                    ]))
                })
                .collect();
            JsonValue::Object(BTreeMap::from([
                ("spaceId".into(), text(&space.space_id)),
                ("role".into(), text(&space.role)),
                ("worktree".into(), opt_text(space.worktree.as_deref())),
                ("state".into(), text(&space.state)),
                ("configured".into(), configured),
                ("applied".into(), applied_json),
                ("live".into(), live_json),
                (
                    "lastTurn".into(),
                    space
                        .last_turn
                        .as_ref()
                        .map(|last| {
                            JsonValue::Object(BTreeMap::from([
                                ("treeId".into(), text(&last.tree_id)),
                                ("epoch".into(), num(last.epoch)),
                                ("closed".into(), JsonValue::Bool(last.closed)),
                                ("memoryValue".into(), text(&last.memory_value)),
                                ("processesValue".into(), num(last.processes_value)),
                                ("processesUnit".into(), text(&last.processes_unit)),
                                ("cpuQuotaBp".into(), num(last.cpu_quota_bp)),
                                ("diskValue".into(), text(&last.disk_value)),
                                ("memoryPeak".into(), opt_num(last.memory_peak)),
                                ("pidsPeak".into(), opt_num(last.pids_peak)),
                                ("breaches".into(), num(last.breaches)),
                                (
                                    "breachesKnown".into(),
                                    last.breaches_known
                                        .map(JsonValue::Bool)
                                        .unwrap_or(JsonValue::Null),
                                ),
                                ("latestBreachAtMs".into(), opt_num(last.latest_breach_at_ms)),
                                (
                                    "latestBreachResource".into(),
                                    opt_text(last.latest_breach_resource.as_deref()),
                                ),
                                (
                                    "latestBreachAction".into(),
                                    opt_text(last.latest_breach_action.as_deref()),
                                ),
                            ]))
                        })
                        .unwrap_or(JsonValue::Null),
                ),
                ("breaches".into(), JsonValue::Array(breaches)),
                (
                    "breachesTruncated".into(),
                    JsonValue::Bool(space.breaches_truncated),
                ),
                (
                    "pendingNextLaunch".into(),
                    JsonValue::Bool(space.pending_next_launch),
                ),
            ]))
        })
        .collect();
    JsonValue::Object(BTreeMap::from([
        ("projectId".into(), text(project_id)),
        ("spaces".into(), JsonValue::Array(spaces)),
    ]))
}
