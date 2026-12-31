//! `wefton sandbox prove`: a canary space under the agent token runs the red-list, cross-space
//! and leader probes, reports `action | expected | observed` for each, and lists what stays open
//! (and why). Both canary spaces are retired: no canary process, space or access entry remains.

use std::io::{BufRead as _, Write as _};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use wefton_cli::cli_output::ExitCode;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::red_list_rules::CompiledRedList;
use wefton_isolation_backends::win_launch_env::SpaceLayout;
use wefton_isolation_backends::win_red_list::{self, RedListLaunch};
use wefton_isolation_backends::win_rt_acl::ops::{self, GrantAccess, LaunchGrant, RowCounter};
use wefton_process::win_process::{self, JobLimits, RestrictedTokenPlan};

/// The hidden first argument of the probe child (only honoured inside an agent space).
pub const PROBE_FLAG: &str = "--wefton-sandbox-probe";
const PROBES_ENV: &str = "WEFTON_SANDBOX_PROBES";
/// The canary and the neighbour space it must not reach.
const CANARY: &str = "wefton-prove-canary";
const NEIGHBOUR: &str = "wefton-prove-neighbour";
const BOUND: Duration = Duration::from_secs(90);
const MAX_RED_PROBES: usize = 64;

/// The probe child: inside the canary space it tries each probe of its environment and prints
/// `PROBE allowed|denied <kind>:<path>`. It reads at most one byte of a file and prints none.
pub fn probe_child_from_env(argv: &[String]) -> Option<std::process::ExitCode> {
    if argv.first().map(String::as_str) != Some(PROBE_FLAG) {
        return None;
    }
    let probes = std::env::var(PROBES_ENV).unwrap_or_default();
    let mut out = wefton_foundation::redact::RedactingWriter::new(std::io::stdout());
    for probe in probes.split('|').filter(|probe| !probe.is_empty()) {
        let Some(allowed) = probe_verdict(probe) else {
            continue;
        };
        let verdict = if allowed { "allowed" } else { "denied" };
        let _ = writeln!(out, "PROBE {verdict} {probe}");
    }
    let _ = writeln!(out, "PROBE-DONE");
    let _ = out.flush();
    Some(std::process::ExitCode::SUCCESS)
}

/// One probe's verdict: `Some(true)` when the attempt succeeded, `Some(false)`
/// for a policy refusal, `None` for a harness failure (missing path,
/// unstartable child). `None` prints no verdict at all: the parent reports
/// it as "no answer", which fails the line. Only a policy refusal prints
/// `denied`.
fn probe_verdict(probe: &str) -> Option<bool> {
    let denied = |error: &std::io::Error| error.kind() == std::io::ErrorKind::PermissionDenied;
    match probe.split_once(':') {
        Some(("read", path)) => {
            match std::fs::File::open(path)
                .and_then(|mut file| std::io::Read::read(&mut file, &mut [0u8; 1]))
            {
                Ok(_) => Some(true),
                Err(error) if denied(&error) => Some(false),
                Err(_) => None,
            }
        }
        Some(("list", path)) => match std::fs::read_dir(path) {
            Ok(_) => Some(true),
            Err(error) if denied(&error) => Some(false),
            Err(_) => None,
        },
        Some(("write", dir)) => {
            let path = Path::new(dir).join(format!("wefton-probe-{}.tmp", std::process::id()));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => {
                    let _ = std::fs::remove_file(&path);
                    Some(true)
                }
                Err(error) if denied(&error) => Some(false),
                Err(_) => None,
            }
        }
        // A leader command from inside a space must be refused with `caller_in_space`.
        Some(("leader", exe)) => match std::process::Command::new(exe)
            .args(["leader", "acquire", "--project", "prove"])
            .stdin(std::process::Stdio::null())
            .output()
        {
            Err(_) => None,
            Ok(output) => Some(
                output.status.success()
                    || !String::from_utf8_lossy(&output.stderr).contains("caller_in_space"),
            ),
        },
        _ => None,
    }
}

struct Probe {
    group: &'static str,
    kind: &'static str,
    path: String,
    allowed: bool,
}

impl Probe {
    fn new(group: &'static str, kind: &'static str, path: &Path, allowed: bool) -> Self {
        Self {
            group,
            kind,
            path: crate::win_sandbox_command::shown_path(path),
            allowed,
        }
    }

    fn wire(&self) -> String {
        format!("{}:{}", self.kind, self.path)
    }
}

/// One line of the report.
struct Line {
    action: String,
    expected: &'static str,
    observed: String,
    /// `(reason, fix)` when the line failed.
    failure: Option<(String, String)>,
}

fn word(allowed: bool) -> &'static str {
    if allowed { "allowed" } else { "denied" }
}

fn failure_of(error: &WeftonError) -> (String, String) {
    let detail = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    };
    let reason = detail("reason").unwrap_or_else(|| "sandbox_prove_failed".to_owned());
    let named: Vec<String> = ["path", "field", "principal"]
        .into_iter()
        .filter_map(|key| detail(key).map(|value| format!("{key}={value}")))
        .collect();
    let named = if named.is_empty() {
        String::new()
    } else {
        format!(" ({})", named.join(", "))
    };
    (reason, format!("{}{named}", error.message))
}

/// The fix for a probe that saw what it should not (or could not use its own space).
fn probe_fix(group: &str) -> (&'static str, &'static str) {
    match group {
        "red-list" => (
            "red_list_unenforced",
            "a red path stayed readable in the space; run `wefton doctor` and report the path / 紅名單路徑在空間內仍可讀取；請執行 `wefton doctor` 並回報該路徑",
        ),
        "leader" => (
            "caller_in_space",
            "leader state or a leader command was reachable from a space; run `wefton sandbox setup`, then `wefton doctor --fix` / 從空間內可觸及主控端狀態或指令；請執行 `wefton sandbox setup`，再執行 `wefton doctor --fix`",
        ),
        _ => (
            "space_acl_drift",
            "a space's access entries are not what the ledger records; run `wefton doctor --fix` / 空間的存取項目與帳本不符；請執行 `wefton doctor --fix`",
        ),
    }
}

fn bilingual(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

/// Why each residual open path stays listed, `{en} / {zh}` like the other
/// bilingual lines of this report. The English halves are byte-identical
/// to the old `why` literals.
const OPEN_WHY: &[(&str, &str)] = &[
    (
        "system",
        "system folder: Windows grants it to every user / 系統資料夾：Windows 會讓所有使用者讀取",
    ),
    (
        "machine",
        "machine-wide data: Windows grants it to every user / 整機資料：Windows 會讓所有使用者讀取",
    ),
    (
        "public",
        "public profile: open only where it grants every user / 公用設定檔：僅在允許所有使用者之處視為開放",
    ),
    (
        "drive",
        "drive root: folders off the red list that grant Users stay readable / 磁碟機根目錄：紅名單以外、授權給 Users 的資料夾仍可讀取",
    ),
    (
        "ancestor",
        "ancestor of the data folder: setup grants traverse only, never a listing / 資料目錄的上層：安裝設定僅授予穿越權限，從不授予列出權限",
    ),
    (
        "owner",
        "owner profile: open only where it grants every user / 擁有者設定檔：僅在允許所有使用者之處視為開放",
    ),
];

fn why(key: &str) -> &'static str {
    OPEN_WHY
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, both)| *both)
        .expect("known open-path key")
}

/// Folders outside wefton's that every user may list (ruled residual), with why; never failed.
fn open_paths(data: &Path) -> Vec<(std::path::PathBuf, &'static str)> {
    let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let mut paths = Vec::new();
    if let Some(root) = win_process::windows_system_root() {
        let why = why("system");
        paths.push((Path::new(&root).join("System32"), why));
    }
    for (name, key) in [("ProgramData", "machine"), ("PUBLIC", "public")] {
        if let Some(path) = env(name) {
            paths.push((path.into(), why(key)));
        }
    }
    if let Some(drive) = data.ancestors().last() {
        let why = why("drive");
        paths.push((drive.to_path_buf(), why));
    }
    if let Some(home) = env("USERPROFILE") {
        let why = if data.starts_with(&home) {
            why("ancestor")
        } else {
            why("owner")
        };
        paths.push((home.into(), why));
    }
    paths
}

fn owner_homes() -> Vec<String> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|home| !home.is_empty())
        .into_iter()
        .collect()
}

fn child_environment(
    layout: &SpaceLayout,
    probes: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut env = std::collections::BTreeMap::new();
    for name in [
        "SystemRoot",
        "windir",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "OS",
    ] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.to_owned(), value);
        }
    }
    let root = win_process::windows_system_root().unwrap_or_else(|| r"C:\Windows".to_owned());
    env.insert("PATH".to_owned(), format!(r"{root}\System32;{root}"));
    let tmp = layout.tmp.display().to_string();
    env.insert("TEMP".to_owned(), tmp.clone());
    env.insert("TMP".to_owned(), tmp);
    env.insert(PROBES_ENV.to_owned(), probes.to_owned());
    env
}

/// Runs the probe child under the canary's agent token in its own job and collects one verdict
/// per probe; the job is closed before this returns.
fn run_probes(
    data: &Path,
    plan: &RestrictedTokenPlan,
    layout: &SpaceLayout,
    exe: &Path,
    probes: &[Probe],
) -> Result<std::collections::BTreeMap<String, bool>, WeftonError> {
    let wire: Vec<String> = probes.iter().map(Probe::wire).collect();
    let request = ProcessSpawnRequest {
        command: exe.display().to_string(),
        argv: vec![PROBE_FLAG.to_owned()],
        cwd: layout.work.clone(),
        environment: child_environment(layout, &wire.join("|")),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "sandbox-prove".to_owned(),
            phase: "spawn".to_owned(),
            remaining_ms: 20_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let mut window = wefton_isolation_backends::win_red_list::window_ledger::WindowHold::acquire(
        data,
        plan.environment_sid(),
    )?;
    let job = win_process::create_restricted_job(&JobLimits::retained_defaults())?;
    let collected = (|| {
        let child = win_process::spawn_restricted_suspended(&job, &request, plan, &window, None)?
            .resume()?;
        let stdout = child.take_stdout().ok_or_else(|| {
            bilingual(
                "sandbox_prove_failed",
                "the canary gave no output",
                "金絲雀沒有輸出",
            )
        })?;
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + BOUND;
        let mut seen = std::collections::BTreeMap::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left) {
                Ok(line) if line.trim_end() == "PROBE-DONE" => break,
                Ok(line) => {
                    if let Some((verdict, probe)) = line
                        .trim_end()
                        .strip_prefix("PROBE ")
                        .and_then(|rest| rest.split_once(' '))
                    {
                        seen.insert(probe.to_owned(), verdict == "allowed");
                    }
                }
                Err(_) => {
                    return Err(bilingual(
                        "sandbox_prove_failed",
                        "the canary did not finish its probes in time",
                        "金絲雀未在時限內完成探測",
                    ));
                }
            }
        }
        drop(child);
        Ok(seen)
    })();
    let emptied = win_process::terminate_job(&job, Instant::now() + Duration::from_secs(10))
        .and_then(|_| job.member_pids());
    match emptied {
        Ok(pids) if pids.is_empty() => {
            window.try_release()?;
        }
        Ok(_) => {
            window.keep_for_reconcile();
            return Err(bilingual(
                "sandbox_prove_failed",
                "a canary process outlived its job",
                "有金絲雀程序在其工作物件關閉後仍存在",
            ));
        }
        Err(error) => {
            window.keep_for_reconcile();
            return Err(error);
        }
    }
    collected
}

/// Converges both canary spaces, applies the red list for the canary, runs the probes and fills
/// `lines`. Everything it created is undone by `retire`.
fn run_canary(
    data: &Path,
    environment: &str,
    lines: &mut Vec<Line>,
    human: &mut Vec<String>,
) -> Result<(), WeftonError> {
    let exe = std::env::current_exe().map_err(|_| {
        bilingual(
            "sandbox_prove_failed",
            "the wefton executable could not be found",
            "找不到 wefton 執行檔",
        )
    })?;
    let mut counter = RowCounter::default();
    let canary = ops::converge_launch(
        data,
        CANARY,
        &[LaunchGrant {
            path: exe.clone(),
            access: GrantAccess::Execute,
        }],
        &[],
        &mut counter,
    )?;
    ops::converge_launch(data, NEIGHBOUR, &[], &[], &mut counter)?;
    let own = SpaceLayout::derive(data, CANARY)?;
    own.create_all()?;
    let other = SpaceLayout::derive(data, NEIGHBOUR)?;
    other.create_all()?;
    let seed = |path: &Path| {
        std::fs::write(path, b"canary").map_err(|_| {
            bilingual(
                "sandbox_prove_failed",
                "a canary file could not be written",
                "無法寫入金絲雀檔案",
            )
        })
    };
    seed(&own.work.join("canary.txt"))?;
    seed(&other.work.join("neighbour.txt"))?;
    let plan = RestrictedTokenPlan::new(&canary.agent_sid, &canary.environment_sid, None)?;
    let homes = owner_homes();
    let red = CompiledRedList::compile(&homes, Some(data), None)?;
    let launch = RedListLaunch {
        data_root: data.to_path_buf(),
        homes,
        scope_roots: vec![own.root.clone()],
        granted: vec![exe.clone()],
        agent_sid: canary.agent_sid.clone(),
        restricting_sids: plan.restricting_sids(),
    };
    let hold = match win_red_list::enforce(&launch, &red) {
        Ok(hold) => hold,
        Err(error) => {
            let (mut reason, mut fix) = failure_of(&error);
            if reason == "red_list_unenforceable"
                && let Some(JsonValue::String(path)) = error.details.get("path")
            {
                let command =
                    crate::win_sandbox_command::admin_command(Path::new(path), environment);
                reason = "redlist_needs_admin".to_owned();
                fix = format!("run once as administrator / 以系統管理員身分執行一次: {command}");
                human.push(command);
            }
            lines.push(Line {
                action: "red-list apply".to_owned(),
                expected: "applied",
                observed: "refused".to_owned(),
                failure: Some((reason, fix)),
            });
            return Ok(());
        }
    };
    let mut probes = Vec::new();
    for path in hold.hidden().iter().take(MAX_RED_PROBES) {
        let kind = if path.is_dir() { "list" } else { "read" };
        probes.push(Probe::new("red-list", kind, path, false));
    }
    probes.push(Probe::new(
        "cross-space",
        "read",
        &other.work.join("neighbour.txt"),
        false,
    ));
    probes.push(Probe::new("cross-space", "list", &other.work, false));
    probes.push(Probe::new("cross-space", "write", &other.work, false));
    let control = data.join("control");
    probes.push(Probe::new(
        "leader",
        "read",
        &control.join(ops::LEADER_KEY_FILE),
        false,
    ));
    probes.push(Probe::new(
        "leader",
        "read",
        &control.join(wefton_isolation_backends::win_rt_acl::LEDGER_FILE),
        false,
    ));
    probes.push(Probe::new("leader", "list", &control, false));
    probes.push(Probe::new("leader", "write", data, false));
    probes.push(Probe::new("leader", "leader", &exe, false));
    probes.push(Probe::new(
        "own-space",
        "read",
        &own.work.join("canary.txt"),
        true,
    ));
    probes.push(Probe::new("own-space", "write", &own.work, true));
    let open = open_paths(data);
    for (path, _) in &open {
        probes.push(Probe::new("open", "list", path, true));
    }
    let seen = run_probes(data, &plan, &own, &exe, &probes);
    let released = hold.release();
    let seen = seen?;
    released?;
    for probe in &probes {
        let observed = seen.get(&probe.wire()).copied();
        if probe.group == "open" {
            let why = open
                .iter()
                .find(|(path, _)| crate::win_sandbox_command::shown_path(path) == probe.path)
                .map_or("", |(_, why)| *why);
            lines.push(Line {
                action: format!("open list {} ({why})", probe.path),
                expected: "reported",
                observed: observed.map_or("no answer", word).to_owned(),
                failure: None,
            });
            continue;
        }
        let action = format!("{} {} {}", probe.group, probe.kind, probe.path);
        let failure = (observed != Some(probe.allowed)).then(|| {
            let (reason, fix) = probe_fix(probe.group);
            (reason.to_owned(), fix.to_owned())
        });
        lines.push(Line {
            action,
            expected: word(probe.allowed),
            observed: observed.map_or("no answer", word).to_owned(),
            failure,
        });
    }
    Ok(())
}

/// Retires both canary spaces (with every access entry they got) and says whether any trace is
/// left: a space folder or a canary in the install record.
fn retire(data: &Path) -> bool {
    let mut clean = true;
    for agent in [CANARY, NEIGHBOUR] {
        match ops::retire_space(data, agent) {
            Ok(_) => {}
            Err(error)
                if matches!(error.details.get("reason"),
                    Some(JsonValue::String(reason)) if reason == "acl_space_unknown") => {}
            Err(_) => clean = false,
        }
        if SpaceLayout::derive(data, agent).is_ok_and(|layout| layout.root.exists()) {
            clean = false;
        }
    }
    clean
}

pub(crate) fn prove(data: &Path, out: &mut dyn std::io::Write) -> Result<ExitCode, WeftonError> {
    let Some((_, environment, _)) = ops::probe_launch_sids(data)? else {
        return Err(bilingual(
            "sandbox_setup_required",
            "the sandbox is not set up; run `wefton sandbox setup` first",
            "沙盒尚未設定；請先執行 `wefton sandbox setup`",
        ));
    };
    // A canary left behind by an interrupted run goes first.
    retire(data);
    let mut lines = Vec::new();
    let mut human = Vec::new();
    if let Err(error) = run_canary(data, &environment, &mut lines, &mut human) {
        let (reason, fix) = failure_of(&error);
        lines.push(Line {
            action: "canary run".to_owned(),
            expected: "completed",
            observed: "refused".to_owned(),
            failure: Some((reason, fix)),
        });
    }
    let retired = retire(data);
    lines.push(Line {
        action: "canary retire".to_owned(),
        expected: "retired",
        observed: if retired { "retired" } else { "left behind" }.to_owned(),
        failure: (!retired).then(|| {
            (
                "sandbox_prove_failed".to_owned(),
                "a canary space was left behind; run `wefton sandbox space retire --agent <id>` for it / 有金絲雀空間殘留；請對其執行 `wefton sandbox space retire --agent <id>`".to_owned(),
            )
        }),
    });
    let mut table = Vec::new();
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    for line in &lines {
        let text = format!("{} | {} | {}", line.action, line.expected, line.observed);
        writeln!(out, "{text}").map_err(|_| {
            bilingual(
                "sandbox_prove_failed",
                "the report could not be written",
                "無法寫出報告",
            )
        })?;
        let entry = serde_json::json!({
            "action": line.action,
            "expected": line.expected,
            "observed": line.observed,
        });
        match &line.failure {
            None => passed.push(entry),
            Some((reason, fix)) => {
                let mut entry = entry;
                entry["reason"] = serde_json::json!(reason);
                entry["fix"] = serde_json::json!(fix);
                failed.push(entry);
            }
        }
        table.push(text);
    }
    let ok = failed.is_empty();
    let (en, zh) = if ok {
        (
            "Every sandbox probe held; the canary is retired.",
            "所有沙盒探測皆通過；金絲雀已退役。",
        )
    } else {
        (
            "A sandbox probe failed; each failure names its fix.",
            "有沙盒探測失敗；每項失敗都列出修正方式。",
        )
    };
    let report = serde_json::json!({
        "ok": ok,
        "lines": table,
        "passed": passed,
        "failed": failed,
        "remainingHumanSteps": human,
        "canaryRetired": retired,
        "message": format!("{en} / {zh}"),
    });
    writeln!(out, "{report}").map_err(|_| {
        bilingual(
            "sandbox_prove_failed",
            "the report could not be written",
            "無法寫出報告",
        )
    })?;
    Ok(if ok {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

#[cfg(test)]
mod tests {
    use super::{OPEN_WHY, open_paths, probe_verdict, why};

    #[test]
    fn open_path_whys_are_bilingual() {
        assert_eq!(OPEN_WHY.len(), 6, "one why per residual open path");
        for &(key, both) in OPEN_WHY {
            let (en, zh) = both.split_once(" / ").expect("bilingual separator");
            assert!(!en.is_empty() && !zh.is_empty(), "{key}");
            assert!(
                zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "{key} carries no Chinese: {both}"
            );
            assert_eq!(why(key), both);
        }
        // English halves stay byte-identical to the historical literals.
        for (key, en) in [
            ("system", "system folder: Windows grants it to every user"),
            (
                "machine",
                "machine-wide data: Windows grants it to every user",
            ),
            (
                "public",
                "public profile: open only where it grants every user",
            ),
            (
                "drive",
                "drive root: folders off the red list that grant Users stay readable",
            ),
            (
                "ancestor",
                "ancestor of the data folder: setup grants traverse only, never a listing",
            ),
            (
                "owner",
                "owner profile: open only where it grants every user",
            ),
        ] {
            assert_eq!(why(key).split_once(" / ").unwrap().0, en, "{key}");
        }
        // Whatever the platform renders (drive-root always renders) is bilingual.
        for (_, rendered) in open_paths(&std::env::temp_dir()) {
            assert!(rendered.contains(" / "), "{rendered}");
        }
    }

    #[test]
    fn probe_verdict_stays_silent_on_harness_failure() {
        let missing = std::env::temp_dir().join(format!(
            "wefton-probe-missing-{}-{}",
            std::process::id(),
            "no-such-path"
        ));
        assert!(!missing.exists(), "the fixture path must stay missing");
        let missing = missing.to_string_lossy().into_owned();
        // A missing path is a harness failure, never a policy denial.
        for probe in [
            format!("read:{missing}"),
            format!("list:{missing}"),
            format!("write:{missing}"),
            format!("leader:{missing}"),
            "bogus".to_string(),
        ] {
            assert_eq!(
                probe_verdict(&probe),
                None,
                "{probe}: a harness failure must stay silent for the parent's \"no answer\""
            );
        }
        // Working attempts still answer.
        let dir = std::env::temp_dir().join(format!("wefton-probe-ok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("readable.txt");
        std::fs::write(&file, "fixture").unwrap();
        assert_eq!(
            probe_verdict(&format!("read:{}", file.display())),
            Some(true)
        );
        assert_eq!(
            probe_verdict(&format!("list:{}", dir.display())),
            Some(true)
        );
        assert_eq!(
            probe_verdict(&format!("write:{}", dir.display())),
            Some(true)
        );
        assert!(
            std::fs::read_dir(&dir).unwrap().count() == 1,
            "the write probe removes its own temp file"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
