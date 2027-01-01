use super::*;

/// The host floor: what the walk cannot see (deleted files held open
/// still fill the disk) is caught here, not by the count. When free space
/// of the data disk drops below the disk floor, the live space that grew
/// most since its last look is stopped, and the reason says so. A space
/// without a baseline only notes one this round; when nothing grew, the
/// filler sits outside the spaces and nothing is stopped.
fn floor_stop_for_project(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    spaces: &[(String, String, Option<String>)],
    now_ms: u64,
    actor: &str,
) -> FloorOutcome {
    let free = wefton_host_state::storage_report::volume_free_bytes(data_dir);
    let Some(free) = free else {
        return FloorOutcome::Clear;
    };
    floor_stop_for_project_with_free(state, data_dir, project_id, spaces, now_ms, actor, free)
}

/// The floor pass with the free bytes injected: production reads the data
/// disk, tests inject a full one.
pub(super) fn floor_stop_for_project_with_free(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    spaces: &[(String, String, Option<String>)],
    now_ms: u64,
    actor: &str,
    free: u64,
) -> FloorOutcome {
    use wefton_process::space_disk::FloorDecision;
    let floor = wefton_policy_rules::policy_limits::DISK_FLOOR_BYTES;
    if free >= floor {
        return FloorOutcome::Clear;
    }
    struct Candidate {
        space_id: String,
        tree_id: String,
        cgroup: String,
        growth: Option<u64>,
        partial: bool,
    }
    let mut measured: Vec<Candidate> = Vec::new();
    for (space_id, _, worktree) in spaces {
        // Only a live tree can fill the disk: a fresh usage sample of a
        // tree that still holds processes.
        let live = read_usage(data_dir, space_id).filter(|file| {
            !file.tree_id.is_empty()
                && usage_fresh(file, now_ms)
                && !file.cgroup.is_empty()
                && !wefton_process::space_observe::cgroup_procs_empty(Path::new(&file.cgroup))
        });
        let Some(file) = live else {
            continue;
        };
        // Launch-time reconciliation measures seats. The running watch
        // accounts for kept build growth through its own samples.
        let Some(measured_space) = walk_space(
            data_dir,
            project_id,
            space_id,
            worktree.as_deref().map(Path::new),
            Some(&file),
            false,
        ) else {
            continue;
        };
        let previous = wefton_process::space_disk::last_look_total(space_id);
        wefton_process::space_disk::note_look_total(space_id, measured_space.total);
        measured.push(Candidate {
            space_id: space_id.clone(),
            tree_id: file.tree_id.clone(),
            cgroup: file.cgroup.clone(),
            growth: previous.map(|prev| measured_space.total.saturating_sub(prev)),
            partial: measured_space.partial,
        });
    }
    let looks: Vec<wefton_process::space_disk::FloorCandidate> = measured
        .iter()
        .map(|candidate| wefton_process::space_disk::FloorCandidate {
            space_id: candidate.space_id.clone(),
            growth: candidate.growth,
            partial: candidate.partial,
        })
        .collect();
    match wefton_process::space_disk::decide_floor(free, floor, &looks) {
        FloorDecision::Clear => FloorOutcome::Clear,
        FloorDecision::Stop { space_id, growth } => {
            let Some(victim) = measured
                .iter()
                .find(|candidate| candidate.space_id == space_id)
            else {
                return FloorOutcome::Clear;
            };
            let limit = if growth.is_some() {
                LimitResource::DiskFloor
            } else {
                LimitResource::DiskFloorUnseen
            };
            let rows = launch_rows_for_space(state, project_id, &victim.space_id).ok();
            let row = rows.as_ref().and_then(|rows| {
                rows.iter()
                    .rev()
                    .find(|row| !row_is_closed(row))
                    .or_else(|| rows.last())
            });
            let tree_id = row.map(|row| row_text(row, "treeId")).unwrap_or_default();
            let epoch = row.map(|row| row_number(row, "launchEpoch")).unwrap_or(0);
            let killed = wefton_process::space_observe::stop_from_reconcile(
                data_dir,
                &victim.space_id,
                &victim.tree_id,
                Path::new(&victim.cgroup),
                &LimitStop::new(limit, Some(free), Some(floor)),
                std::time::Instant::now()
                    + std::time::Duration::from_millis(
                        wefton_isolation_rules::space_budget::LAUNCH_CLEANUP_MS,
                    ),
            );
            let answer = limit_state(&disk_evidence(true, true));
            let observed = if let Some(grew) = growth {
                format!(
                    "data disk free {} below floor {}; {} grew most (+{})",
                    format_bytes(free),
                    format_bytes(floor),
                    victim.space_id,
                    format_bytes(grew),
                )
            } else {
                format!(
                    "data disk free {} below floor {}; {} size cannot be seen (a folder cannot be listed)",
                    format_bytes(free),
                    format_bytes(floor),
                    victim.space_id,
                )
            };
            let tag = if tree_id.is_empty() {
                victim.tree_id.clone()
            } else {
                tree_id.clone()
            };
            record_breach_if_absent(
                state,
                project_id,
                &BreachParams {
                    space_id: &victim.space_id,
                    tree_id: if tree_id.is_empty() {
                        &victim.tree_id
                    } else {
                        &tree_id
                    },
                    epoch,
                    resource: "disk_floor",
                    limit_value: &format_bytes(floor),
                    unit: "bytes",
                    observed_value: &observed,
                    enforcement: answer.state,
                    action: if killed { "stopped" } else { "stop_refused" },
                    detected_by: "disk_floor",
                },
                actor,
                now_ms,
            )
            .ok()
            .flatten();
            FloorOutcome::Stopped {
                space_id: victim.space_id.clone(),
                tag: format!("disk_floor:{tag}"),
                killed,
            }
        }
        FloorDecision::Wait { reason: _ } => {
            // Rule (c): nobody is stopped, but no new launch may pile on.
            // One idempotent marker row per tree, so the leader hears the
            // wait reason once no matter how many launches queue behind it.
            let reason = "data disk free space is below the floor, and no space grew enough to be the filler, so new launches wait; free space on the data disk and retry / 資料磁碟可用空間已低於下限，且沒有空間增長到足以判定為填充者，因此新的啟動等待；請釋放資料磁碟空間後重試"
                .to_string();
            if let Some((launching, _, _)) = spaces.first() {
                let file = read_usage(data_dir, launching)
                    .filter(|file| !file.tree_id.is_empty() && usage_fresh(file, now_ms));
                let (tree_id, epoch) = file
                    .map(|file| {
                        let epoch = launch_rows_for_space(state, project_id, launching)
                            .ok()
                            .and_then(|rows| {
                                rows.iter()
                                    .rev()
                                    .find(|row| row_text(row, "treeId") == file.tree_id)
                                    .map(|row| row_number(row, "launchEpoch"))
                            })
                            .unwrap_or(0);
                        (file.tree_id, epoch)
                    })
                    .unwrap_or_default();
                let answer = limit_state(&disk_evidence(true, true));
                record_breach_if_absent(
                    state,
                    project_id,
                    &BreachParams {
                        space_id: launching,
                        tree_id: &tree_id,
                        epoch,
                        resource: "disk_floor",
                        limit_value: &format_bytes(floor),
                        unit: "bytes",
                        observed_value: &reason,
                        enforcement: answer.state,
                        action: "waiting",
                        detected_by: "disk_floor",
                    },
                    actor,
                    now_ms,
                )
                .ok()
                .flatten();
            }
            FloorOutcome::Wait { reason }
        }
    }
}

/// Reconcile every space of a project: the binding space with its disk
/// sample, the others on counters alone (cheap). Best-effort per space: one
/// bad row never blocks the rest.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_project(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    spaces: &[(String, String, Option<String>)],
    stored_limits: &JsonValue,
    sandbox: Option<&wefton_isolation_rules::iso_policy::SandboxPolicy>,
    disk_for: Option<&str>,
    now_ms: u64,
    actor: &str,
) -> BTreeMap<String, ReconcileOutcome> {
    let host = wefton_isolation_rules::space_budget::HostCaps::linux();
    let mut outcomes = BTreeMap::new();
    for (space_id, role, worktree) in spaces {
        let review_builds = review_builds_for(state, project_id, role);
        let Ok(budget) = wefton_isolation_rules::space_budget::resolve_with(
            stored_limits,
            sandbox,
            role,
            &host,
            &wefton_isolation_rules::space_budget::ResolveOpts {
                review_builds,
                is_check: false,
            },
        ) else {
            continue;
        };
        let disk_root = if disk_for == Some(space_id.as_str()) {
            worktree.as_deref().map(Path::new)
        } else {
            None
        };
        if let Ok(outcome) = reconcile_space(
            state, data_dir, project_id, space_id, &budget, disk_root, now_ms, actor,
        ) {
            outcomes.insert(space_id.clone(), outcome);
        }
    }
    match floor_stop_for_project(state, data_dir, project_id, spaces, now_ms, actor) {
        FloorOutcome::Clear => {}
        FloorOutcome::Stopped {
            space_id,
            tag,
            killed,
        } => {
            let outcome = outcomes.entry(space_id).or_default();
            outcome.killed = killed;
            outcome.breaches.push(tag);
        }
        FloorOutcome::Wait { reason } => {
            // New launches wait with the reason instead of piling on: the
            // launching space carries it out of the reconcile.
            let launching = disk_for
                .filter(|space| spaces.iter().any(|(id, _, _)| id.as_str() == *space))
                .or_else(|| spaces.first().map(|(id, _, _)| id.as_str()));
            if let Some(launching) = launching {
                outcomes
                    .entry(launching.to_string())
                    .or_default()
                    .floor_wait = Some(reason);
            }
        }
    }
    outcomes
}

/// One measure of what a space holds on the disk: its work folder, the kept
/// build slot bound into its sandboxes, and the scratch folder of its seat
/// (kind `temp`). The walk counts those roots to the end over several
/// bounded [`DiskWalker`] looks on one walker, which keeps its position,
/// plus the allocated blocks its own processes hold open without a name.
/// A part that could not be read is named as not counted: the total
/// is a lower bound with a mark, never zero and never silently complete.
/// Only a deadline spent mid-pass leaves the count unconfirmed, so the
/// spaces view says "still counting" only while that is true. The live
/// view includes the kept slot separately; the pre-launch reconcile
/// and floor passes use the same measurement for the seat only.
///
/// [`DiskWalker`]: wefton_process::space_disk::DiskWalker
pub(super) fn walk_space(
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    work: Option<&Path>,
    usage: Option<&UsageFile>,
    include_kept: bool,
) -> Option<wefton_process::space_disk::MeasuredSpace> {
    let mut roots = space_measure_roots(
        data_dir,
        project_id,
        space_id,
        work.and_then(|work| work.to_str()),
    );
    if !include_kept {
        roots.retain(|root| !root.is_kept_build());
    }
    if roots.is_empty() {
        return None;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let walk = wefton_process::space_disk::walk_roots(&roots, deadline);
    // The held-open blocks come from the space's own live scope, if the
    // usage file names one; readers with no live scope walk alone.
    let held = match usage.filter(|file| !file.cgroup.is_empty()) {
        None => Default::default(),
        Some(file) => match wefton_process::space_disk::data_device(data_dir) {
            Some(dev) => wefton_process::space_disk::held_open_usage(
                Path::new(&file.cgroup),
                dev,
                &roots,
                deadline,
            ),
            None => wefton_process::space_disk::HeldOpen {
                partial: true,
                ..Default::default()
            },
        },
    };
    let total = walk.seat_allocated().saturating_add(held.seat);
    // Floor policy uses the walk's completeness. Missing descriptors
    // qualify the reported total without changing the stop decision.
    let partial = !walk.exact;
    Some(wefton_process::space_disk::MeasuredSpace {
        walk,
        held_open: held.seat,
        held_open_partial: held.partial,
        total,
        partial,
    })
}
