use super::*;

fn ms_to_human(usec: u64) -> String {
    if usec < 1000 {
        format!("{usec} us")
    } else if usec < 60_000_000 {
        format!("{} ms", usec / 1000)
    } else {
        format!("{} s", usec / 1_000_000)
    }
}

/// Plain words first, then one line per space and resource. The state line
/// and the last-turn summary say what is true in English and Traditional
/// Chinese; the resource lines keep the machine tokens the JSON form
/// carries, except the never-started segment, which reads as a fault and
/// is plain words in text (the JSON form keeps `not_applied`).
pub fn render_text(project_id: &str, spaces: &[InventorySpace], cpu_degraded: bool) -> String {
    let mut out = format!("project {project_id} spaces {}\n", spaces.len());
    for space in spaces {
        let id = &space.space_id;
        let role = &space.role;
        let age = space
            .live
            .age_ms
            .map(format_age)
            .unwrap_or_else(|| space.live.status.clone());
        let applied = &space.applied;
        // State: what is true right now, in plain words.
        match space.state.as_str() {
            "running" => out.push_str(&format!(
                "{id} {role} running: a sandbox is running now / 執行中：沙盒正在運行\n"
            )),
            "idle" => out.push_str(&format!(
                "{id} {role} idle: no sandbox is running now / 閒置：目前沒有沙盒在運行\n"
            )),
            "never_started" => out.push_str(&format!(
                "{id} {role} never started since the limits update / 自限額更新後尚未啟動\n"
            )),
            _ if applied.status == "not_applied" => out.push_str(&format!(
                "{id} {role} ran before, but no launch was recorded / 曾經運行，但沒有啟動紀錄\n"
            )),
            _ if space.live.status == "stale" => out.push_str(&format!(
                "{id} {role} stale: last sample {age} ago, running state unknown / 取樣過時：上次取樣為 {age} 前，運行狀態未知\n"
            )),
            _ => out.push_str(&format!(
                "{id} {role} no sample yet / 尚無取樣\n"
            )),
        }
        // Memory.
        let cfg = &space.budget.memory;
        let mut line = format!("{id} {role} memory {} {} | ", cfg.value, cfg.source);
        match (&applied.status.as_str(), &applied.memory) {
            (s, Some(memory)) if *s == "applied" || *s == "closed" || *s == "unknown" => {
                line.push_str(&format!(
                    "applied {} {} {} | ",
                    memory.value,
                    memory.enforcement,
                    applied.mechanism.as_deref().unwrap_or("?"),
                ));
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match space.live.status.as_str() {
            "recorded" => {
                let current = space
                    .live
                    .memory_current
                    .map(format_bytes)
                    .unwrap_or_else(|| "unknown".into());
                let peak = space
                    .live
                    .memory_peak
                    .map(format_bytes)
                    .unwrap_or_else(|| "unknown".into());
                line.push_str(&format!("live {current} peak {peak}"));
                if space.live.at_cap_memory {
                    line.push_str(" atCap");
                }
            }
            "stale" if space.state == "idle" => {
                // Nothing runs now: the stored last peak is the truth.
                let peak = applied
                    .final_memory_peak
                    .map(format_bytes)
                    .unwrap_or_else(|| "not recorded".into());
                line.push_str(&format!("ended peak {peak}"));
            }
            "stale" => line.push_str("live stale, values withheld"),
            other => line.push_str(&format!("live {other}")),
        }
        line.push_str(&format!(" | {age}\n"));
        out.push_str(&line);
        // CPU: the slice carries the pool; each scope carries its weight
        // plus a hard cap of its own exactly when a person set one.
        let mut line = format!(
            "{id} {role} cpu {:.1} cores {} machine {}bp",
            space.budget.cpu_cores, space.budget.cpu_source, space.budget.cpu_machine_bp
        );
        if space.budget.cpu_shared {
            line.push_str(&format!(
                " configured pool {:.1} cores CPUWeight={}",
                space.budget.cpu_pool_cores, space.budget.cpu_weight
            ));
        }
        if let Some(clamped) = space.budget.cpu_clamped_from {
            line.push_str(&format!(" clampedFrom {clamped}bp"));
        }
        if let Some(cap) = space.budget.cpu_scope_cap_bp {
            line.push_str(&format!(" scope cap {cap}bp"));
            if space.budget.cpu_shared && cap > space.budget.cpu_quota_bp {
                line.push_str(" (also bounded by the pool)");
            }
        } else if space.budget.cpu_shared {
            line.push_str(if cpu_degraded {
                " scope weight unverified on this machine"
            } else {
                " scope shares by weight"
            });
        }
        line.push_str(" | ");
        match applied.status.as_str() {
            s if s == "applied" || s == "closed" || s == "unknown" => {
                match applied.cpu_quota_bp {
                    Some(quota) => line.push_str(&format!(
                        "applied {}bp {} | ",
                        quota,
                        applied.cpu_enforcement.as_deref().unwrap_or("?"),
                    )),
                    // Weight only under the slice pool: no per-scope quota.
                    // The recorded launch weight names what the scope
                    // carries; the live budget is what the next launch
                    // would resolve.
                    None if applied.cpu_weight.is_some() => line.push_str(&format!(
                        "applied weight {} {} | ",
                        applied.cpu_weight.unwrap_or_default(),
                        applied.cpu_enforcement.as_deref().unwrap_or("?"),
                    )),
                    None => line.push_str(&format!(
                        "applied {} | ",
                        applied.cpu_enforcement.as_deref().unwrap_or("?"),
                    )),
                }
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match space.live.status.as_str() {
            "recorded" => {
                let used = space
                    .live
                    .cpu_used_usec
                    .map(ms_to_human)
                    .unwrap_or_else(|| "unknown".into());
                let throttled = space
                    .live
                    .cpu_throttled_usec
                    .map(ms_to_human)
                    .unwrap_or_else(|| "unknown".into());
                line.push_str(&format!("live used {used} throttled {throttled}"));
                if space.live.cpu_slowed {
                    // Throttled by its own cap: the line names that key and
                    // the command that lifts it. A check tree slowed by the
                    // check value names the check key, never the role's.
                    let key = if applied
                        .tree_id
                        .as_deref()
                        .is_some_and(|tree| tree.starts_with("check-"))
                    {
                        "check".to_string()
                    } else {
                        cpu_role_key(role).to_string()
                    };
                    let raise = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        &format!("cpu.{key}=<cores>"),
                    )
                    .bare();
                    let raise_zh = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        &format!("cpu.{key}=<核心數>"),
                    )
                    .bare();
                    line.push_str(&format!(
                        " slowed by its CPU limit; raise with `{raise}` / 受 CPU 限額拖慢；請以 `{raise_zh}` 調高"
                    ));
                } else if space.live.cpu_slowed_pool {
                    // Throttled by the slice: all agents together use the N
                    // cores that wefton may take; the pool key lifts it.
                    let pool = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        "cpu.total=<cores>",
                    )
                    .bare();
                    let pool_zh = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        "cpu.total=<核心數>",
                    )
                    .bare();
                    line.push_str(&format!(
                        " slowed: all agents together use the {:.1} cores that wefton may take; raise with `{pool}` / 拖慢：所有代理共用 wefton 可用的 {:.1} 核心；請以 `{pool_zh}` 調高",
                        space.budget.cpu_pool_cores,
                        space.budget.cpu_pool_cores,
                    ));
                }
            }
            "stale" if space.state == "idle" => {
                let used = applied
                    .final_cpu_used_usec
                    .map(ms_to_human)
                    .unwrap_or_else(|| "not recorded".into());
                line.push_str(&format!("ended used {used}"));
            }
            "stale" => line.push_str("live stale, values withheld"),
            other => line.push_str(&format!("live {other}")),
        }
        line.push_str(&format!(" | {age}\n"));
        out.push_str(&line);
        // Processes.
        let cfg = &space.budget.processes;
        let mut line = format!(
            "{id} {role} processes {} {} {}",
            cfg.value, cfg.unit, cfg.source
        );
        if let Some(clamped) = cfg.clamped_from.as_deref() {
            line.push_str(&format!(" clampedFrom {clamped}"));
        }
        line.push_str(" | ");
        match (&applied.status.as_str(), &applied.processes) {
            (s, Some(pids)) if *s == "applied" || *s == "closed" || *s == "unknown" => {
                line.push_str(&format!(
                    "applied {} {} {} | ",
                    pids.value, pids.unit, pids.enforcement,
                ));
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match space.live.status.as_str() {
            "recorded" => {
                let current = space
                    .live
                    .pids_current
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into());
                let peak = space
                    .live
                    .pids_peak
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into());
                line.push_str(&format!("live {current} peak {peak}"));
                if space.live.at_cap_processes {
                    line.push_str(" atCap");
                }
            }
            "stale" if space.state == "idle" => {
                let peak = applied
                    .final_pids_peak
                    .map(|peak| peak.to_string())
                    .unwrap_or_else(|| "not recorded".into());
                line.push_str(&format!("ended peak {peak}"));
            }
            "stale" => line.push_str("live stale, values withheld"),
            other => line.push_str(&format!("live {other}")),
        }
        line.push_str(&format!(" | {age}\n"));
        out.push_str(&line);
        // Disk.
        let cfg = &space.budget.disk;
        let entries = &space.budget.entries;
        let mut line = format!(
            "{id} {role} disk {} {} entries {} {} | ",
            cfg.value, cfg.source, entries.value, entries.source
        );
        match (&applied.status.as_str(), &applied.disk) {
            (s, Some(disk)) if *s == "applied" || *s == "closed" || *s == "unknown" => {
                line.push_str(&format!("applied {} {} | ", disk.value, disk.enforcement,));
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match (&space.live.disk, space.live.disk_status.as_str()) {
            (Some(disk), _) => {
                let mut kinds: Vec<String> = disk
                    .by_kind
                    .iter()
                    .filter(|(kind, _)| {
                        kind.as_str() != wefton_process::space_disk::KIND_KEPT_BUILDS
                    })
                    .map(|(kind, usage)| {
                        // Nothing read of a part is not the same as empty.
                        match usage.partial {
                            true if usage.allocated == 0 => format!("{kind} not counted"),
                            true => format!("{kind} {} partial", format_bytes(usage.allocated)),
                            false => format!("{kind} {}", format_bytes(usage.allocated)),
                        }
                    })
                    .collect();
                kinds.sort();
                let held = if disk.held_open_partial && disk.held_open_bytes == 0 {
                    "; held open not counted / 已開啟未命名的檔案未計入".to_owned()
                } else if disk.held_open_partial {
                    format!(
                        "; at least {} held open / 至少 {} 為已開啟未命名",
                        format_bytes(disk.held_open_bytes),
                        format_bytes(disk.held_open_bytes),
                    )
                } else if disk.held_open_bytes > 0 {
                    format!(
                        "; of it {} held open / 其中 {} 為已開啟未命名",
                        format_bytes(disk.held_open_bytes),
                        format_bytes(disk.held_open_bytes),
                    )
                } else {
                    String::new()
                };
                // Nothing read of the whole space is not the same as empty.
                let total = if disk.status == "partial" && disk.total_allocated == 0 {
                    "not counted".to_owned()
                } else {
                    format_bytes(disk.total_allocated)
                };
                // A root that could not be opened counts no entry, so an
                // unread whole shows no entry count at all.
                let entries = if disk.entries > 0 {
                    format!("; {} entries", disk.entries)
                } else {
                    String::new()
                };
                line.push_str(&format!(
                    "live {total} ({kinds}{entries}{held})",
                    kinds = kinds.join(", "),
                ));
                if let Some(pct) = space.live.disk_pct {
                    line.push_str(&format!(" {pct}% of budget"));
                }
                // A partial or unfinished total is a lower bound, never a
                // clean number; an unfinished pass keeps counting.
                if disk.status == "partial" {
                    line.push_str(" partial");
                }
                if disk.status == "unconfirmed" {
                    line.push_str(" counting, totals are a lower bound");
                }
                if let Some(kept) = disk
                    .by_kind
                    .get(wefton_process::space_disk::KIND_KEPT_BUILDS)
                {
                    let state = if kept.partial { ", partial" } else { "" };
                    line.push_str(&format!(
                        " | kept_builds {} ({}/{} cache entries{state})",
                        format_bytes(disk.kept_cache_bytes),
                        disk.kept_entries,
                        disk.kept_entries_cap,
                    ));
                    if disk.kept_entries_cap > 0 && disk.kept_entries > disk.kept_entries_cap {
                        line.push_str(" over kept entries cap / 超出保留建置項目數上限");
                    }
                }
                if space.live.disk_near_budget {
                    line.push_str(
                        " warning disk over 80% of budget / 警告：磁碟用量超過預算的 80%",
                    );
                }
                if disk.unreadable_entries > 0 {
                    line.push_str(&format!(" unreadable {}", disk.unreadable_entries));
                }
                if disk.links_skipped > 0 {
                    line.push_str(&format!(" linksSkipped {}", disk.links_skipped));
                }
            }
            (None, status) => line.push_str(&format!("live {status}")),
        }
        line.push('\n');
        out.push_str(&line);
        // Cargo home: configured only; the scratch size a turn or check gets.
        let cfg = &space.budget.cargo_home;
        let mut line = format!("{id} {role} cargoHome {} {}", cfg.value, cfg.source);
        if let Some(clamped) = cfg.clamped_from.as_deref() {
            line.push_str(&format!(" clampedFrom {clamped}"));
        }
        line.push('\n');
        out.push_str(&line);
        if space.pending_next_launch {
            out.push_str(&format!(
                "{id} {role} note pendingNextLaunch configured differs from applied\n"
            ));
        }
        // Last turn: its limits, what it used at most, and its breaches.
        if space.state == "idle"
            && let Some(last) = &space.last_turn
        {
            out.push_str(&format!(
                "{id} last turn had limits memory {} processes {} cpu {}bp disk {} / 上一回合的限額：記憶體{}、處理程序{}、CPU{}bp、磁碟{}\n",
                last.memory_value,
                last.processes_value,
                last.cpu_quota_bp,
                last.disk_value,
                last.memory_value,
                last.processes_value,
                last.cpu_quota_bp,
                last.disk_value,
            ));
            let memory_peak = last
                .memory_peak
                .map(format_bytes)
                .unwrap_or_else(|| "not recorded".into());
            let memory_peak_zh = last
                .memory_peak
                .map(format_bytes)
                .unwrap_or_else(|| "未記錄".into());
            let pids_peak = last
                .pids_peak
                .map(|peak| peak.to_string())
                .unwrap_or_else(|| "not recorded".into());
            let pids_peak_zh = last
                .pids_peak
                .map(|peak| peak.to_string())
                .unwrap_or_else(|| "未記錄".into());
            out.push_str(&format!(
                "{id} last turn used at most memory {memory_peak} processes {pids_peak} / 上一回合最多使用：記憶體{memory_peak_zh}、處理程序{pids_peak_zh}\n"
            ));
            if last.closed && last.breaches_known == Some(true) && last.breaches == 0 {
                out.push_str(&format!("{id} last turn: no breach / 上一回合：無違規\n"));
            } else if last.closed
                && (last.breaches_known == Some(true)
                    || last.latest_breach_action.as_deref() == Some("stopped"))
            {
                let count = if last.breaches == 1 {
                    "1 breach".to_string()
                } else {
                    format!("{} breaches", last.breaches)
                };
                let day = last
                    .latest_breach_at_ms
                    .filter(|ms| *ms > 0)
                    .map(format_day);
                match day {
                    Some(day) => out.push_str(&format!(
                        "{id} last turn: {count}, latest on {day} / 上一回合：{}次違規，最近一次在{day}\n",
                        last.breaches,
                    )),
                    None => out.push_str(&format!(
                        "{id} last turn: {count} / 上一回合：{}次違規\n",
                        last.breaches,
                    )),
                }
                // A stopped turn ends with the reason and the command.
                if last.latest_breach_action.as_deref() == Some("stopped")
                    && let Some(resource) = last.latest_breach_resource.as_deref()
                {
                    let zh = match resource {
                        "disk" => "磁碟",
                        "disk_entries" => "項目數",
                        "disk_floor" | "disk_floor_unseen" => "磁碟可用空間",
                        "kept_builds" => "保留的建置資料夾快取",
                        "kept_build_entries" => "保留的建置資料夾項目數",
                        "kept_build_depth" => "建置資料夾深度",
                        "kept_build_unreadable" => "無法讀取的建置資料夾",
                        "memory" => "記憶體",
                        "processes" => "處理程序",
                        other => other,
                    };
                    let inspect = inspect_command(id);
                    out.push_str(&format!(
                        "{id} last turn ended: {resource} over budget; inspect with `{inspect}` / 上一回合因{zh}超出預算而結束；執行 `{inspect}` 查看詳情\n"
                    ));
                }
            } else if last.closed {
                out.push_str(&format!(
                    "{id} last turn: breaches not known, the final read failed / 上一回合：最終讀取失敗，是否有違規未知\n"
                ));
            } else {
                out.push_str(&format!(
                    "{id} last turn did not close; breaches not known / 上一回合未正常結束，是否有違規未知\n"
                ));
            }
        }
        for breach in &space.breaches {
            out.push_str(&format!(
                "{id} breach {} {} observed {} action {} detectedBy {} atMs {} inspect {}\n",
                breach.resource,
                breach.limit_value,
                breach.observed_value,
                breach.action,
                breach.detected_by,
                breach.at_ms,
                inspect_command(id),
            ));
        }
        if space.breaches_truncated {
            out.push_str(&format!(
                "{id} breaches truncated, showing {MAX_BREACHES_SHOWN}\n"
            ));
        }
    }
    out
}
