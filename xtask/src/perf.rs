//! `cargo xtask perf`: time and memory of daily commands on a release
//! build. `measure` prints one table (median of 10 cold + 10 warm runs);
//! `check` fails when a command goes over its budget; `idle` reports CPU
//! and wake-ups of an idle runner, session host and MCP server.
//!
//! 日常命令的時間與記憶體：measure 印出一張表，check 超過預算即失敗，
//! idle 回報閒置行程的 CPU 與喚醒次數。

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::perf_scen::{self, Ctx, Row};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

use std::path::Path;

fn usage() -> i32 {
    eprintln!(
        "Usage: cargo xtask perf <measure|check|idle> [options]\n\
         \n  measure [--binary P] [--probe P] [--fake-acp P] [--iterations N]\n\
         \t  [--scenarios a,b] [--workdir D] [--json]\n\
         \tmeasure daily commands on a release build; prints one table\n\
         \t在 release 建置上測量日常命令；印出一張表\n\
         \t--workdir names a PARENT; every run makes a fresh 0700 folder\n\
         \tof its own in it and removes only that one (kept on failure).\n\
         \t--workdir 是父目錄；每次執行建一個新的 0700 目錄，只刪它。\n\
         \n  check [--binary P] [--probe P] [--fake-acp P] [--budget F] [--full]\n\
         \tfail when a command goes over its budget (quick subset; --full: all)\n\
         \t命令超過預算即失敗（快速子集；--full 跑全部）\n\
         \n  idle [--binary P] [--probe P] [--fake-acp P] [--minutes N]\n\
         \treport CPU seconds and wake-ups of idle runner/session/MCP\n\
         \t回報閒置行程的 CPU 秒數與喚醒次數"
    );
    2
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn base_env(home: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("WEFTON_RUNNER_AUTO_START".to_string(), "0".to_string()),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("HOME".to_string(), home.to_string_lossy().into_owned()),
        ("TZ".to_string(), "UTC".to_string()),
        ("LANG".to_string(), "C".to_string()),
    ])
}

fn make_ctx(args: &[String], default_iters: usize) -> Result<Ctx, String> {
    let root = workspace();
    let release = root.join("target").join("release");
    let binary = flag(args, "--binary")
        .map(PathBuf::from)
        .unwrap_or_else(|| release.join("wefton"));
    let probe = flag(args, "--probe")
        .map(PathBuf::from)
        .unwrap_or_else(|| release.join("examples").join("perf_probe"));
    // The stand-in CLI needs test-runtime, which release forbids; it is a
    // debug binary. The measured driver is always the release binary.
    let fake_acp = flag(args, "--fake-acp")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target").join("debug").join("wefton-fake-acp"));
    for (label, path) in [
        ("binary", &binary),
        ("probe", &probe),
        ("fake-acp", &fake_acp),
    ] {
        if !path.is_file() {
            return Err(format!(
                "{label} not found / 找不到: {} (build release first / 請先建 release)",
                path.display()
            ));
        }
    }
    // `--workdir` names a PARENT. Every run makes a new folder of its
    // own in it (random name, mode 0700); nothing that was there before
    // the run is changed, moved or removed.
    let parent = flag(args, "--workdir")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target").join("perf-work"));
    std::fs::create_dir_all(&parent)
        .map_err(|e| format!("workdir parent failed / 工作目錄父層失敗: {e}"))?;
    let owned = crate::perf_run::OwnedDir::create(&parent, "run")?;
    let run_id = owned
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "run".to_string());
    let work = owned.path.clone();
    let home = work.join("home");
    crate::perf_run::fresh_dir(&owned, &home)?;
    let iters = flag(args, "--iterations")
        .map(|v| v.parse().unwrap_or(0))
        .unwrap_or(default_iters);
    if iters == 0 {
        return Err("iterations must be >= 1 / 次數須 >= 1".to_string());
    }
    let env_base = base_env(&home);
    let time_file = work.join("time.txt");
    eprintln!("perf: run {run_id} in {} / 工作目錄", parent.display());
    Ok(Ctx {
        parent,
        work,
        run_id,
        owned,
        binary,
        probe,
        fake_acp,
        workspace: root,
        env_base,
        time_file,
        iters,
    })
}

/// After a run: on success remove the run's own folder through its held
/// handle (nothing else is ever removed); on failure keep it for diagnosis.
fn finish_run_dir(ctx: &Ctx, rc: i32) -> i32 {
    if rc != 0 {
        eprintln!(
            "perf: kept {} for diagnosis / 已保留供診斷",
            ctx.work.display()
        );
        return rc;
    }
    match crate::perf_run::remove_owned_dir(&ctx.owned, &ctx.parent) {
        Ok(()) => rc,
        Err(error) => {
            eprintln!("perf: WARNING: run dir not removed: {error} / 工作目錄未刪除");
            rc
        }
    }
}

fn print_table(rows: &[Row]) {
    println!(
        "{:<16} {:<5} {:>4} {:>10} {:>10} {:>10} {:>10} {:>10} {:>6} {:>6} {:<10}",
        "scenario",
        "mode",
        "n",
        "wall_ms",
        "cpu_ms",
        "rss_mb",
        "min_ms",
        "max_ms",
        "p_peak",
        "fd_peak",
        "stable"
    );
    for row in rows {
        println!(
            "{:<16} {:<5} {:>4} {:>10.1} {:>10.1} {:>10.1} {:>10.1} {:>10.1} {:>6.0} {:>6.0} {:<10}",
            row.id,
            row.mode,
            row.n,
            row.wall_ms,
            row.cpu_ms,
            row.rss_mb,
            row.wall_min_ms,
            row.wall_max_ms,
            row.peak_procs,
            row.peak_fds,
            if row.stable { "yes" } else { "NOT-STABLE" }
        );
    }
    println!("notes: medians; wall/cpu = GNU time (descendants included); rss = peak MiB;");
    println!("min/max = fastest/slowest run;");
    println!("p_peak/fd_peak = peak processes/open files at the same time, sampled every 5 ms;");
    println!("cold = fresh data copy, warm = reused data;");
    println!("stable = wall spread under 10% (NOT-STABLE rows never decide a release).");
    println!(
        "說明：中位數；wall/cpu 含子行程；rss 為峰值；min/max 為最快/最慢；p_peak/fd_peak 為同時峰值，每 5 毫秒取樣；stable 為 wall 散布小於 10%，不穩定列不作發行依據。"
    );
}

fn print_json(rows: &[Row]) {
    println!("[");
    for (i, row) in rows.iter().enumerate() {
        println!(
            "  {{\"scenario\": \"{}\", \"mode\": \"{}\", \"n\": {}, \"wall_ms\": {:.3}, \
             \"cpu_ms\": {:.3}, \"rss_mb\": {:.3}, \"peak_procs_5ms\": {:.0}, \"peak_fds_5ms\": {:.0}, \
             \"wall_min_ms\": {:.3}, \"wall_max_ms\": {:.3}, \"stable\": {}, \"wall_spread\": {:.4}}}{}",
            row.id,
            row.mode,
            row.n,
            row.wall_ms,
            row.cpu_ms,
            row.rss_mb,
            row.peak_procs,
            row.peak_fds,
            row.wall_min_ms,
            row.wall_max_ms,
            row.stable,
            row.wall_spread,
            if i + 1 == rows.len() { "" } else { "," }
        );
    }
    println!("]");
}

fn cmd_measure(args: &[String]) -> i32 {
    if !cfg!(target_os = "linux") {
        eprintln!("perf measure needs Linux / 效能量測需要 Linux");
        return 2;
    }
    let ctx = match make_ctx(args, 10) {
        Ok(ctx) => ctx,
        Err(error) => {
            eprintln!("perf measure: {error}");
            return 2;
        }
    };
    let wanted: Option<Vec<String>> =
        flag(args, "--scenarios").map(|v| v.split(',').map(|s| s.trim().to_string()).collect());
    let json = args.iter().any(|a| a == "--json");
    let mut rows = Vec::new();
    for id in perf_scen::scenario_ids() {
        if let Some(want) = &wanted
            && !want.iter().any(|w| w == id)
        {
            continue;
        }
        for mode in perf_scen::modes(id) {
            eprintln!("perf: {id}/{mode} ({} runs)…", ctx.iters);
            match perf_scen::run_scenario(&ctx, id, mode) {
                Ok(row) => {
                    // Keep the last run's outputs next to the table for
                    // diagnosis (per-run reports, modes, counts). Fresh
                    // names in the run dir; kept only when the run fails.
                    let _ = crate::perf_run::fresh_write(
                        &ctx.work.join(format!("last-{id}-{mode}.out")),
                        &row.last_stdout,
                    );
                    let _ = crate::perf_run::fresh_write(
                        &ctx.work.join(format!("last-{id}-{mode}.err")),
                        row.last_stderr_tail.as_bytes(),
                    );
                    rows.push(row);
                }
                Err(error) => {
                    eprintln!("perf: {id}/{mode} FAILED / 失敗: {error}");
                    return finish_run_dir(&ctx, 1);
                }
            }
        }
    }
    if json {
        print_json(&rows);
    } else {
        print_table(&rows);
    }
    finish_run_dir(&ctx, 0)
}

#[derive(Debug, serde::Deserialize)]
struct BudgetFile {
    scenarios: BTreeMap<String, BudgetEntry>,
    /// Scenarios the harness measures but the release check does not
    /// judge, each with its reason. A scenario in neither this list nor
    /// `scenarios` fails the release check.
    #[serde(default)]
    measured_not_judged: BTreeMap<String, String>,
}

#[derive(Debug, serde::Deserialize)]
struct BudgetEntry {
    cold: Option<BudgetNumbers>,
    warm: Option<BudgetNumbers>,
}

#[derive(Debug, serde::Deserialize, Clone, Copy)]
struct BudgetNumbers {
    wall_ms: f64,
    cpu_ms: f64,
    rss_mb: f64,
}

/// The quick subset also runs in the release check (no repos, no stand-in).
const QUICK: &[&str] = &["status", "task-create", "models-list", "doctor", "mcp-call"];

fn cmd_check(args: &[String]) -> i32 {
    if !cfg!(target_os = "linux") {
        eprintln!("perf check needs Linux / 預算檢查需要 Linux");
        return 2;
    }
    let mut check_args = args.to_vec();
    if flag(args, "--iterations").is_none() {
        check_args.push("--iterations".to_string());
        check_args.push("2".to_string());
    }
    let ctx = match make_ctx(&check_args, 2) {
        Ok(ctx) => ctx,
        Err(error) => {
            eprintln!("perf check: {error}");
            return 2;
        }
    };
    let budget_path = flag(args, "--budget")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace().join("xtask").join("perf-budget.json"));
    let text = match std::fs::read_to_string(&budget_path) {
        Ok(text) => text,
        Err(_) => {
            eprintln!(
                "perf check: no budget file / 無預算檔: {}",
                budget_path.display()
            );
            return 2;
        }
    };
    let budgets: BudgetFile = match serde_json::from_str(&text) {
        Ok(budgets) => budgets,
        Err(error) => {
            eprintln!("perf check: bad budget file / 預算檔錯誤: {error}");
            return 2;
        }
    };
    // Release parity: every scenario is budgeted or listed with a reason;
    // a scenario in neither fails here, before anything is measured.
    for id in perf_scen::scenario_ids() {
        let budgeted = budgets
            .scenarios
            .get(id)
            .is_some_and(|entry| entry.cold.is_some());
        if !budgeted && !budgets.measured_not_judged.contains_key(id) {
            eprintln!(
                "perf check: {id} has neither a budget row nor a measured-not-judged reason / 無預算又無列名: {id}"
            );
            return finish_run_dir(&ctx, 2);
        }
    }
    let full = args.iter().any(|a| a == "--full");
    let ids: Vec<&str> = if full {
        perf_scen::scenario_ids()
    } else {
        QUICK.to_vec()
    };
    let mut failures = 0;
    for id in ids {
        for mode in perf_scen::modes(id) {
            if !full && mode != "cold" {
                continue;
            }
            eprintln!("perf check: {id}/{mode}…");
            let row = match perf_scen::run_scenario(&ctx, id, mode) {
                Ok(row) => row,
                Err(error) => {
                    eprintln!("perf check: {id}/{mode} FAILED / 失敗: {error}");
                    return finish_run_dir(&ctx, 1);
                }
            };
            let budget = budgets.scenarios.get(id).and_then(|entry| {
                if mode == "cold" {
                    entry.cold
                } else {
                    entry.warm
                }
            });
            let Some(budget) = budget else {
                if let Some(reason) = budgets.measured_not_judged.get(id) {
                    println!("SKIP perf {id}/{mode}: measured, not judged ({reason}) / 量測但不評");
                    continue;
                }
                eprintln!(
                    "perf check: {id}/{mode} has neither a budget row nor a measured-not-judged reason / 無預算又無列名"
                );
                return finish_run_dir(&ctx, 2);
            };
            // A row that is not stable never decides a release.
            if !row.stable {
                println!(
                    "UNSTABLE perf {id}/{mode}: wall spread {:.1}% over {} runs, not judged / 不穩定，不評",
                    row.wall_spread * 100.0,
                    row.n
                );
                continue;
            }
            let mut over = Vec::new();
            if row.wall_ms > budget.wall_ms {
                over.push(format!("wall {:.0}>{:.0}ms", row.wall_ms, budget.wall_ms));
            }
            if row.cpu_ms > budget.cpu_ms {
                over.push(format!("cpu {:.0}>{:.0}ms", row.cpu_ms, budget.cpu_ms));
            }
            if row.rss_mb > budget.rss_mb {
                over.push(format!("rss {:.0}>{:.0}MB", row.rss_mb, budget.rss_mb));
            }
            if over.is_empty() {
                println!(
                    "PASS perf {id}/{mode}: wall {:.0}ms cpu {:.0}ms rss {:.0}MB",
                    row.wall_ms, row.cpu_ms, row.rss_mb
                );
            } else {
                println!("FAIL perf {id}/{mode}: {} / 超過預算", over.join(" "));
                failures += 1;
            }
        }
    }
    if failures > 0 {
        println!("perf check: {failures} over budget / {failures} 項超過預算");
        finish_run_dir(&ctx, 1)
    } else {
        println!("perf check: all within budget / 全部在預算內");
        finish_run_dir(&ctx, 0)
    }
}

#[cfg(target_os = "linux")]
fn cmd_idle(args: &[String]) -> i32 {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use crate::perf_scen::PROJECT;

    let ctx = match make_ctx(args, 1) {
        Ok(ctx) => ctx,
        Err(error) => {
            eprintln!("perf idle: {error}");
            return 2;
        }
    };
    let minutes: u64 = flag(args, "--minutes")
        .map(|v| v.parse().unwrap_or(0))
        .unwrap_or(10);
    if minutes == 0 {
        eprintln!("perf idle: minutes must be >= 1 / 分鐘數須 >= 1");
        return finish_run_dir(&ctx, 2);
    }
    // Fixtures: a seeded project for the runner, session base + worker for
    // the session host, a small data dir for MCP.
    let data = ctx.work.join("idle-data");
    if let Err(error) = crate::perf_run::fresh_dir(&ctx.owned, &data) {
        eprintln!("perf idle: {error}");
        return finish_run_dir(&ctx, 1);
    }
    let seed = Command::new(&ctx.probe)
        .args([
            "seed",
            data.to_str().unwrap(),
            "--tasks",
            "5",
            "--messages",
            "5",
            "--agents",
            "2",
        ])
        .env_clear()
        .envs(ctx.env_base.iter())
        .stdin(Stdio::null())
        .output();
    if !seed.is_ok_and(|o| o.status.success()) {
        eprintln!("perf idle: seed failed / 植入失敗");
        return finish_run_dir(&ctx, 1);
    }
    let mut procs: Vec<IdleProc> = Vec::new();
    // The session runs one multi-hop turn with the stand-in CLI. It ends
    // after the turn instead of idling (no CLI flag keeps it resident);
    // the row below then reports `exited` with its lifetime.
    eprintln!("perf idle: session fixture… (stand-in CLI)");
    let (sess_data, runtime, leader, sess_project) =
        match crate::perf_scen::session_base(&ctx, "idle") {
            Ok(base) => base,
            Err(error) => {
                eprintln!("perf idle: session fixture failed / 失敗: {error}");
                return finish_run_dir(&ctx, 1);
            }
        };
    let (agent, run) = match crate::perf_scen::spawn_worker(
        &ctx,
        &sess_data,
        &sess_project,
        &runtime,
        &leader,
        "idle-w",
    ) {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("perf idle: spawn worker failed / 失敗: {error}");
            return finish_run_dir(&ctx, 1);
        }
    };
    let session_argv = [
        "session",
        "run",
        "--write",
        "--project",
        sess_project.as_str(),
        "--agent",
        agent.as_str(),
        "--run-id",
        run.as_str(),
        "--actor",
        "human:perf",
        "--max-hops",
        "1000000",
    ];
    if let Err(error) = spawn_grouped_child(&ctx, "mcp", &data, &["mcp"], &mut procs)
        .and_then(|_| spawn_grouped_child(&ctx, "session", &sess_data, &session_argv, &mut procs))
    {
        eprintln!("perf idle: {error}");
        return finish_run_dir(&ctx, 1);
    }
    // The runner daemon is started by the product (`runner start` detaches),
    // never by this tool directly: the start CLI is waited on like any
    // short command, and the daemon is then found through this run's own
    // data dir pid record and pinned by start time. It is stopped through
    // `runner stop` at the end, never by a signal from this tool.
    eprintln!("perf idle: runner start…");
    let mut start_cmd = Command::new(&ctx.binary);
    start_cmd
        .args([
            "runner",
            "start",
            "--daemon",
            "--project",
            PROJECT,
            "--actor",
            "human:perf",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .env_clear()
        .envs(ctx.env_base.iter())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let start_child = match start_cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("perf idle: spawn runner start failed / 啟動失敗: {error}");
            return finish_run_dir(&ctx, 1);
        }
    };
    match wait_cli(start_child, 120, "runner start") {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("perf idle: runner start exited {status} / 啟動失敗");
            return finish_run_dir(&ctx, 1);
        }
        Err(error) => {
            eprintln!("perf idle: {error}");
            return finish_run_dir(&ctx, 1);
        }
    }
    let (daemon_pid, daemon_start) = match pin_runner_daemon(&ctx, &data) {
        Ok(pinned) => pinned,
        Err(error) => {
            eprintln!("perf idle: {error}");
            return finish_run_dir(&ctx, 1);
        }
    };
    procs.push(IdleProc {
        name: "runner",
        target: IdleTarget::Daemon {
            pid: daemon_pid,
            start: daemon_start,
        },
        data: Some(data.clone()),
        last_alive: None,
        exit_code: None,
        exit_signal: None,
        leftover: Vec::new(),
    });
    let t0 = Instant::now();
    // Settle: the session runs its first turn (~13 s); the first sample
    // must not include it. Poll liveness each second so an early exit is
    // timestamped. Liveness comes from the held handles only (grouped
    // children via a NOWAIT poll that never reaps; the daemon via its
    // pinned pid record): no scan decides it.
    for _ in 0..60 {
        for proc in &mut procs {
            poll_idle_alive(proc, t0);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let started = Instant::now();
    let deadline = Duration::from_secs(minutes * 60);
    // Idle samples every 10 s.
    let mut samples: BTreeMap<&str, Vec<IdleSample>> = BTreeMap::new();
    while started.elapsed() < deadline {
        for proc in &mut procs {
            samples
                .entry(proc.name)
                .or_default()
                .push(sample_idle_proc(proc, t0));
        }
        if procs.iter_mut().all(|p| !idle_alive(p)) {
            break;
        }
        std::thread::sleep(Duration::from_secs(10));
    }
    println!(
        "{:<10} {:>8} {:>10} {:>10} {:>10} {:<10}",
        "process", "secs", "cpu_s", "wakeups", "peak_mb", "status"
    );
    for proc in &mut procs {
        let series = samples.get(proc.name).cloned().unwrap_or_default();
        // Liveness at the end of the window, before teardown ends what is
        // still running.
        let end_alive = idle_alive(proc);
        teardown_idle_proc(&ctx, proc);
        let lifetime = proc.last_alive.unwrap_or(Duration::ZERO).as_secs();
        let (secs, cpu_s, wakeups, peak, mut status) = summarize_idle(
            &series,
            end_alive,
            started.elapsed().as_secs(),
            lifetime,
            proc.exit_code,
        );
        if !proc.leftover.is_empty() {
            status = "leftover".to_string();
        } else if status.starts_with("exited")
            && proc.exit_code.is_none()
            && let Some(signal) = proc.exit_signal.as_deref()
        {
            eprintln!(
                "perf idle: {} died by {signal} before teardown / 行程提前被訊號結束",
                proc.name
            );
        }
        println!(
            "{:<10} {:>8} {:>10.2} {:>10} {:>10.1} {:<10}",
            proc.name, secs, cpu_s, wakeups, peak, status
        );
    }
    println!("notes: USER_HZ=100; wakeups = voluntary + involuntary context switches;");
    println!(
        "status idle = alive at the end (secs = idle window); exited:N = left after ~secs with code N."
    );
    println!(
        "status leftover = alive after teardown; named above, never force-ended. mcp/session 結束自己的群組後回收；runner 由 runner stop 停止。"
    );
    println!("說明：每秒時脈 tick 為 100；喚醒次數為自願加非自願換手。");
    println!(
        "說明：idle 為結束時仍存活（secs 為閒置秒數）；exited:N 為約 secs 秒後以代碼 N 結束；leftover 為停止後仍存活，僅具名、不強行結束。"
    );
    if procs.iter().any(|p| !p.leftover.is_empty()) {
        eprintln!(
            "perf: kept {} (leftover processes still reference it) / 有殘留行程，保留",
            ctx.work.display()
        );
        return 0;
    }
    finish_run_dir(&ctx, 0)
}

/// Spawn a foreground child this tool starts itself, in a group of its own.
/// No marker: sampling and teardown go through the held Child handle and
/// its group id, so a second run beside this one shares nothing with it.
#[cfg(target_os = "linux")]
fn spawn_grouped_child(
    ctx: &Ctx,
    name: &'static str,
    data: &std::path::Path,
    argv: &[&str],
    procs: &mut Vec<IdleProc>,
) -> Result<(), String> {
    use std::process::{Command, Stdio};

    use wefton_process::process_group::spawn_grouped;

    let mut command = Command::new(&ctx.binary);
    command
        .args(argv)
        .arg("--data-dir")
        .arg(data)
        .env_clear()
        .envs(ctx.env_base.iter())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = spawn_grouped(&mut command).map_err(|e| format!("spawn {name}: {e}"))?;
    if child.id_for_words() <= 1 {
        return Err(format!("spawn {name}: refused degenerate id / 拒絕無效 id"));
    }
    procs.push(IdleProc {
        name,
        target: IdleTarget::Group { child },
        data: None,
        last_alive: None,
        exit_code: None,
        exit_signal: None,
        leftover: Vec::new(),
    });
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn cmd_idle(_args: &[String]) -> i32 {
    eprintln!("perf idle needs Linux / 閒置量測需要 Linux");
    2
}

/// One idle sample: (user_hz, sys_hz, vol, invol, hwm_kb).
#[cfg(any(test, target_os = "linux"))]
type IdleSample = (u64, u64, u64, u64, u64);

#[cfg(target_os = "linux")]
enum IdleTarget {
    /// A foreground child this tool started, in a group of its own. The
    /// group ends while the leader is still our unreaped child; the leader
    /// is reaped last, through the close itself. Never `try_wait`ed before
    /// the close: reaping early would break the teardown's identity pin.
    Group { child: wefton_process::reap::Waited },
    /// The product's detached runner daemon: found through this run's own
    /// data dir pid record, pinned by start time. Never signaled by this
    /// tool; stopped through `runner stop`, named when it survives.
    Daemon { pid: u32, start: u64 },
}

#[cfg(target_os = "linux")]
struct IdleProc {
    name: &'static str,
    target: IdleTarget,
    /// Own data dir, for the runner stop/status calls.
    data: Option<std::path::PathBuf>,
    /// Time since spawn when last observed alive; `None` if never seen alive.
    last_alive: Option<std::time::Duration>,
    exit_code: Option<i32>,
    /// Death signal observed at teardown, when the code is unknown.
    exit_signal: Option<String>,
    /// Survivors after teardown: (pid, comm), NAMED, never ended.
    leftover: Vec<(u32, String)>,
}

/// Pids this sample may read: the held group of a child we spawned, or the
/// pinned daemon plus its group (its turn workers). Read-only; the list
/// never feeds a signal.
#[cfg(target_os = "linux")]
fn idle_member_pids(proc: &IdleProc) -> Vec<u32> {
    match &proc.target {
        IdleTarget::Group { child } => crate::perf_run::group_member_pids(child.id_for_words()),
        IdleTarget::Daemon { pid, start } => {
            // Only a held pin admits the group: a reused pid names a
            // stranger, and the stranger's group is not ours to count.
            if crate::perf_run::proc_start_time(*pid) != Some(*start) {
                return Vec::new();
            }
            let mut members = crate::perf_run::group_member_pids(*pid);
            if !members.contains(pid) {
                members.push(*pid);
            }
            members
        }
    }
}

/// Liveness from the held handles only. Grouped children are polled with
/// waitid-NOWAIT, which never reaps; the daemon holds while its start-time
/// pin holds.
#[cfg(target_os = "linux")]
fn idle_alive(proc: &mut IdleProc) -> bool {
    match &mut proc.target {
        IdleTarget::Group { child } => {
            let exited = wefton_process::process_group::grouped_root_exited(child).unwrap_or(false);
            !exited || !crate::perf_run::group_member_pids(child.id_for_words()).is_empty()
        }
        IdleTarget::Daemon { pid, start } => crate::perf_run::proc_start_time(*pid) == Some(*start),
    }
}

#[cfg(target_os = "linux")]
fn poll_idle_alive(proc: &mut IdleProc, t0: std::time::Instant) {
    if idle_alive(proc) {
        proc.last_alive = Some(t0.elapsed());
    }
}

#[cfg(target_os = "linux")]
fn sample_idle_proc(proc: &mut IdleProc, t0: std::time::Instant) -> IdleSample {
    use crate::perf_run::{proc_status, proc_times};

    let mut cpu = (0, 0);
    let mut vol = 0;
    let mut invol = 0;
    let mut hwm = 0;
    if idle_alive(proc) {
        proc.last_alive = Some(t0.elapsed());
    }
    for pid in idle_member_pids(proc) {
        if let Some((u, s)) = proc_times(pid) {
            cpu.0 += u;
            cpu.1 += s;
        }
        if let Some((h, v, iv)) = proc_status(pid) {
            hwm = hwm.max(h);
            vol += v;
            invol += iv;
        }
    }
    (cpu.0, cpu.1, vol, invol, hwm)
}

/// End what this run started: grouped children end by group (TERM grace,
/// then KILL) while still our unreaped children and reap last; the daemon
/// stops through the product's own `runner stop`. Whatever survives is
/// NAMED in `leftover`, never force-ended.
#[cfg(target_os = "linux")]
fn teardown_idle_proc(ctx: &Ctx, proc: &mut IdleProc) {
    use crate::perf_run::{group_member_pids, proc_comm, proc_start_time};

    match &mut proc.target {
        IdleTarget::Group { child } => {
            let id = child.id_for_words();
            match wefton_process::process_group::close_group_graceful(
                child,
                std::time::Instant::now() + std::time::Duration::from_secs(30),
                std::time::Duration::from_secs(5),
            ) {
                Ok(report) => {
                    proc.exit_code = report.exit_code;
                    proc.exit_signal = report.signal;
                }
                Err(error) => {
                    for pid in group_member_pids(id) {
                        let comm = proc_comm(pid).unwrap_or_else(|| "?".to_string());
                        eprintln!(
                            "perf idle: LEFTOVER {} pid={pid} comm={comm} ({}) / 未結束，僅具名",
                            proc.name, error.message
                        );
                        proc.leftover.push((pid, comm));
                    }
                    if proc.leftover.is_empty() {
                        eprintln!(
                            "perf idle: {} teardown failed but no members remain ({}) / 無殘留",
                            proc.name, error.message
                        );
                    }
                }
            }
        }
        IdleTarget::Daemon { pid, start } => {
            let data = proc.data.clone().unwrap_or_default();
            let mut stop = std::process::Command::new(&ctx.binary);
            stop.args([
                "runner",
                "stop",
                "--project",
                crate::perf_scen::PROJECT,
                "--actor",
                "human:perf",
                "--data-dir",
                data.to_str().unwrap_or(""),
            ])
            .env_clear()
            .envs(ctx.env_base.iter())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
            match stop
                .spawn()
                .map_err(|e| e.to_string())
                .and_then(|child| wait_cli(child, 60, "runner stop"))
            {
                Ok(status) if status.success() => {}
                outcome => eprintln!("perf idle: runner stop said {outcome:?} / 停止命令未成功"),
            }
            // Name whatever survives; never signal it.
            if proc_start_time(*pid) == Some(*start) {
                let comm = proc_comm(*pid).unwrap_or_else(|| "?".to_string());
                eprintln!(
                    "perf idle: LEFTOVER runner pid={pid} comm={comm} (runner stop left it; not killed) / 未結束，僅具名"
                );
                proc.leftover.push((*pid, comm));
            }
            for member in group_member_pids(*pid) {
                if member == *pid || proc.leftover.iter().any(|(p, _)| *p == member) {
                    continue;
                }
                let comm = proc_comm(member).unwrap_or_else(|| "?".to_string());
                eprintln!(
                    "perf idle: LEFTOVER runner worker pid={member} comm={comm} (not killed) / 未結束，僅具名"
                );
                proc.leftover.push((member, comm));
            }
        }
    }
}

/// Wait for a short CLI child we spawned. On timeout the child — our own
/// unreaped handle — is ended by handle, never by id.
#[cfg(target_os = "linux")]
fn wait_cli(
    mut child: std::process::Child,
    secs: u64,
    what: &str,
) -> Result<std::process::ExitStatus, String> {
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => return Err(format!("{what}: wait failed / 等待失敗: {error}")),
        }
        if start.elapsed() > std::time::Duration::from_secs(secs) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{what}: no exit within {secs}s; ended our own child / 無回應，已結束"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(target_os = "linux")]
fn runner_status(ctx: &Ctx, data: &std::path::Path) -> Result<Vec<u8>, String> {
    crate::perf_scen::cli_run(
        ctx,
        &[
            "runner",
            "status",
            "--json",
            "--project",
            crate::perf_scen::PROJECT,
            "--actor",
            "human:perf",
            "--data-dir",
            data.to_str().unwrap_or(""),
        ],
        &std::collections::BTreeMap::new(),
    )
}

/// Pin the runner daemon this run started: pid from this run's own data
/// dir record, start time from /proc, and a comm check so a reused pid
/// naming a stranger is refused instead of tracked.
#[cfg(target_os = "linux")]
fn pin_runner_daemon(ctx: &Ctx, data: &std::path::Path) -> Result<(u32, u64), String> {
    use crate::perf_run::{proc_comm, proc_start_time};

    let start = std::time::Instant::now();
    let pid = loop {
        let out = runner_status(ctx, data)?;
        if let Some(pid) = daemon_pid(&out) {
            break pid;
        }
        if start.elapsed() > std::time::Duration::from_secs(30) {
            return Err("runner daemon never recorded its pid / 常駐程序未記錄 pid".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    };
    let Some(pinned) = proc_start_time(pid) else {
        return Err(format!(
            "runner daemon pid {pid} already gone / 常駐程序已結束"
        ));
    };
    let comm = proc_comm(pid).unwrap_or_default();
    if !comm.contains("wefton") {
        return Err(format!(
            "runner daemon pid {pid} is '{comm}', not wefton; refusing to track / 拒絕追蹤陌生行程"
        ));
    }
    Ok((pid, pinned))
}

/// Daemon pid from `runner status --json` (`{"daemon": {"pid": N, ...}}`),
/// `None` when no daemon is recorded. Refuses degenerate ids.
#[cfg(any(test, target_os = "linux"))]
fn daemon_pid(status_json: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(status_json);
    let at = text.find("\"daemon\"")?;
    let rest = &text[at + 8..];
    let head: String = rest
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(6)
        .collect();
    if head.starts_with(":null") {
        return None;
    }
    // The daemon object is flat; stay inside it so a later running-row pid
    // is never mistaken for the daemon's.
    let scope = rest.split('}').next().unwrap_or("");
    let pid_at = scope.find("\"pid\"")?;
    let after = scope[pid_at + 5..].trim_start_matches([' ', '\t', ':', '"']);
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok().filter(|pid| *pid > 1)
}

/// One idle row from the sample series: (secs, cpu_s, wakeups, peak_mb,
/// status). Maxima, not the last sample: an early exit leaves trailing
/// zeros. A dead process reports its lifetime with `exited`, never a
/// full idle window of zeros.
#[cfg(any(test, target_os = "linux"))]
fn summarize_idle(
    series: &[IdleSample],
    alive: bool,
    idle_secs: u64,
    lifetime_secs: u64,
    exit_code: Option<i32>,
) -> (u64, f64, u64, f64, String) {
    let first = series.first().cloned().unwrap_or((0, 0, 0, 0, 0));
    let cpu_max = series.iter().map(|s| s.0 + s.1).max().unwrap_or(0);
    let wake_max = series.iter().map(|s| s.2 + s.3).max().unwrap_or(0);
    // Linux x86_64 USER_HZ is 100; the sampler documents the assumption.
    let cpu_s = cpu_max.saturating_sub(first.0 + first.1) as f64 / 100.0;
    let wakeups = wake_max.saturating_sub(first.2 + first.3);
    let peak = series.iter().map(|s| s.4).max().unwrap_or(0) as f64 / 1024.0;
    if alive {
        (idle_secs, cpu_s, wakeups, peak, "idle".to_string())
    } else {
        let code = exit_code.map_or("?".to_string(), |c| c.to_string());
        (
            lifetime_secs,
            cpu_s,
            wakeups,
            peak,
            format!("exited:{code}"),
        )
    }
}

pub fn run(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        return usage();
    };
    match sub {
        "measure" => cmd_measure(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "idle" => cmd_idle(&args[1..]),
        _ => usage(),
    }
}

/// Workdir ownership at the entry point: `--workdir` names a parent whose
/// pre-existing content (the review's `repos/ours`-without-marker shape
/// included) survives the run byte-identical; the run's own folder is
/// fresh and 0700. Unix-only: the tool runs on Linux only.
#[cfg(all(test, unix))]
mod rundir_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::{finish_run_dir, make_ctx};

    fn fake_bin(dir: &std::path::Path, name: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, b"fake").expect("fake binary");
        path.to_string_lossy().into_owned()
    }

    fn make_args(parent: &std::path::Path) -> Vec<String> {
        vec![
            "--binary".to_string(),
            fake_bin(parent, "wefton"),
            "--probe".to_string(),
            fake_bin(parent, "perf_probe"),
            "--fake-acp".to_string(),
            fake_bin(parent, "wefton-fake-acp"),
            "--workdir".to_string(),
            parent.to_string_lossy().into_owned(),
            "--iterations".to_string(),
            "3".to_string(),
        ]
    }

    #[test]
    fn workdir_parent_keeps_everything_and_run_dir_is_fresh() {
        let parent = std::env::temp_dir().join(format!(
            "perf-rundir-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&parent).expect("parent");
        // The review's shape: a pre-existing repos/ours without the exact
        // marker, plus a file, a cache-looking name, and a link.
        let ours = parent.join("repos").join("ours");
        std::fs::create_dir_all(&ours).expect("plant ours");
        std::fs::write(ours.join("precious"), b"user data").expect("plant data");
        std::fs::write(ours.join(".perf-head"), b"stale\n").expect("plant marker");
        std::fs::write(parent.join("note.txt"), b"keep me").expect("plant note");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&ours, parent.join("ours-link")).expect("plant link");
        let args = make_args(&parent);
        let ctx = make_ctx(&args, 10).expect("make ctx");
        assert_eq!(ctx.iters, 3, "flag honored");
        assert_eq!(ctx.parent, parent);
        assert!(ctx.work.starts_with(&parent) && ctx.work != parent);
        assert_eq!(
            ctx.work.file_name().expect("run name").to_string_lossy(),
            ctx.run_id
        );
        let mode = std::fs::symlink_metadata(&ctx.work)
            .expect("stat run dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "run dir is 0700");
        let inside: Vec<_> = std::fs::read_dir(&ctx.work)
            .expect("list run dir")
            .flatten()
            .collect();
        assert_eq!(inside.len(), 1, "only home/ so far: {inside:?}");
        // Nothing that was there before is changed, moved or removed.
        assert_eq!(
            std::fs::read(ours.join("precious"))
                .expect("precious")
                .as_slice(),
            b"user data"
        );
        assert_eq!(
            std::fs::read(parent.join("note.txt"))
                .expect("note")
                .as_slice(),
            b"keep me"
        );
        assert!(
            std::fs::symlink_metadata(parent.join("ours-link"))
                .expect("link stat")
                .file_type()
                .is_symlink(),
            "the planted link is still a link"
        );
        // Success removes only the run's own folder.
        assert_eq!(finish_run_dir(&ctx, 0), 0);
        assert!(!ctx.work.exists(), "run dir removed");
        assert_eq!(
            std::fs::read(ours.join("precious"))
                .expect("precious after")
                .as_slice(),
            b"user data"
        );
        std::fs::remove_dir_all(&parent).expect("remove test parent");
    }

    #[test]
    fn failed_run_keeps_its_dir() {
        let parent = std::env::temp_dir().join(format!(
            "perf-rundir-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&parent).expect("parent");
        let args = make_args(&parent);
        let ctx = make_ctx(&args, 10).expect("make ctx");
        assert_eq!(finish_run_dir(&ctx, 1), 1);
        assert!(ctx.work.is_dir(), "failed run keeps its dir for diagnosis");
        crate::perf_run::remove_owned_dir(&ctx.owned, &ctx.parent).expect("test cleanup");
        std::fs::remove_dir_all(&parent).expect("remove test parent");
    }
}

/// Budget coverage: every scenario the harness can measure either has a
/// budget row or stands in the budget file's `measured_not_judged` list
/// with a reason; the release check fails when a scenario is in neither.
/// This test keeps the three sources (Rust scenario list, release subset,
/// budget file) in sync by parsing the other two.
#[cfg(test)]
mod budget_coverage_tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use super::{BudgetFile, QUICK};

    fn workspace() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf()
    }

    /// Quoted strings inside `NAME = (...)` in perf_check.py (kept
    /// one-name-per-line so this stays a dumb parser).
    fn py_tuple(text: &str, name: &str) -> Vec<String> {
        let start = text
            .find(&format!("{name} = ("))
            .unwrap_or_else(|| panic!("{name} missing from perf_check.py"));
        let end = text[start..]
            .find(')')
            .map(|i| start + i)
            .expect("tuple end");
        let mut out = Vec::new();
        let mut rest = &text[start..end];
        while let Some(open) = rest.find('\'') {
            rest = &rest[open + 1..];
            let close = rest.find('\'').expect("closing quote");
            out.push(rest[..close].to_string());
            rest = &rest[close + 1..];
        }
        out
    }

    fn budget() -> BudgetFile {
        let path = workspace().join("xtask").join("perf-budget.json");
        let text = std::fs::read_to_string(&path).expect("read budget file");
        serde_json::from_str(&text).expect("parse budget file")
    }

    #[test]
    fn release_subset_and_scenario_list_match() {
        let py = std::fs::read_to_string(
            workspace()
                .join("tools")
                .join("release")
                .join("perf_check.py"),
        )
        .expect("read perf_check.py");
        let quick: BTreeSet<String> = QUICK.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            py_tuple(&py, "SCENARIOS")
                .into_iter()
                .collect::<BTreeSet<_>>(),
            quick,
            "perf_check SCENARIOS must be the xtask QUICK subset"
        );
        let all: BTreeSet<String> = crate::perf_scen::scenario_ids()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            py_tuple(&py, "SCENARIOS_ALL")
                .into_iter()
                .collect::<BTreeSet<_>>(),
            all,
            "perf_check SCENARIOS_ALL must be every scenario"
        );
    }

    #[test]
    fn every_scenario_is_budgeted_or_listed() {
        let budgets = budget();
        for id in crate::perf_scen::scenario_ids() {
            let budgeted = budgets
                .scenarios
                .get(id)
                .is_some_and(|entry| entry.cold.is_some());
            let listed = budgets.measured_not_judged.contains_key(id);
            assert!(
                budgeted || listed,
                "{id} has neither a budget row nor a measured-not-judged reason"
            );
        }
    }

    #[test]
    fn release_measures_or_lists_everything_exactly_once() {
        let py = std::fs::read_to_string(
            workspace()
                .join("tools")
                .join("release")
                .join("perf_check.py"),
        )
        .expect("read perf_check.py");
        let measured: BTreeSet<String> = py_tuple(&py, "SCENARIOS").into_iter().collect();
        let all: BTreeSet<String> = py_tuple(&py, "SCENARIOS_ALL").into_iter().collect();
        let budgets = budget();
        let listed: BTreeSet<String> = budgets.measured_not_judged.keys().cloned().collect();
        for id in &all {
            let in_measured = measured.contains(id);
            let in_listed = listed.contains(id);
            assert!(
                in_measured != in_listed,
                "{id} must be measured by release or listed with a reason, not both/none"
            );
        }
    }
}

#[cfg(test)]
mod idle_tests {
    use super::{daemon_pid, summarize_idle};

    #[test]
    fn daemon_pid_reads_the_daemon_object_only() {
        let live = br#"{"daemon": {"pid": 4242, "status": "running", "alive": true}, "running": [{"pid": 999}]}"#;
        assert_eq!(daemon_pid(live), Some(4242));
        assert_eq!(daemon_pid(br#"{"daemon": null, "running": []}"#), None);
        assert_eq!(
            daemon_pid(br#"{"daemon": {"pid": null, "status": "stopped"}}"#),
            None
        );
        // A running-row pid is never mistaken for the daemon's.
        assert_eq!(
            daemon_pid(br#"{"daemon": {"status": "stopped"}, "running": [{"pid": 999}]}"#),
            None
        );
        // Degenerate ids are refused.
        assert_eq!(daemon_pid(br#"{"daemon": {"pid": 1}}"#), None);
        assert_eq!(daemon_pid(br#"{"daemon": {"pid": 0}}"#), None);
        assert_eq!(daemon_pid(br#"{}"#), None);
    }

    #[test]
    fn exited_process_reports_lifetime_not_idle_window() {
        // `session run` ends after its turn instead of idling: the row
        // must say so (idle-1 printed zeros with a full 602 s, hiding
        // that the process was long dead).
        // 結束的行程須回報存活秒數，不可寫滿 602 秒。
        let series = vec![(100, 50, 10, 5, 2048), (0, 0, 0, 0, 0)];
        let (secs, cpu, wakes, peak, status) = summarize_idle(&series, false, 600, 13, Some(0));
        assert_eq!(secs, 13);
        assert_eq!(status, "exited:0");
        assert_eq!((cpu, wakes, peak), (0.0, 0, 2.0));
    }

    #[test]
    fn alive_process_reports_idle_window_and_deltas() {
        let series = vec![(100, 0, 10, 0, 1024), (160, 0, 30, 0, 2048)];
        let (secs, cpu, wakes, peak, status) = summarize_idle(&series, true, 600, 0, None);
        assert_eq!(secs, 600);
        assert_eq!(status, "idle");
        assert!((cpu - 0.6).abs() < 1e-9);
        assert_eq!(wakes, 20);
        assert_eq!(peak, 2.0);
    }

    #[test]
    fn empty_series_is_all_zeros() {
        let (secs, cpu, wakes, peak, status) = summarize_idle(&[], false, 600, 0, None);
        assert_eq!((secs, cpu, wakes, peak), (0, 0.0, 0, 0.0));
        assert_eq!(status, "exited:?");
    }
}
