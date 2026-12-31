use std::path::Path;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_rt_acl::ops::{self, Finding, InstallFacts, RowCounter};
use wefton_isolation_rules::win_acl_plan::{
    AclPlanInput, AclPlanRefusal, AclRow, AncestorState, DEFAULT_REGISTRY_KEYS, StoreCatalogue,
    check_rows, default_store_roots, plan, refusal_text, space_rows,
};

struct Flags {
    agent: Option<String>,
    registry_keys: Vec<String>,
    all: bool,
    words: Vec<String>,
}

fn parse(argv: &[String]) -> Result<Flags, WeftonError> {
    let mut flags = Flags {
        agent: None,
        registry_keys: Vec::new(),
        all: false,
        words: Vec::new(),
    };
    let mut items = argv.iter().skip(1);
    // An option given twice is refused, as on every command; only
    // --registry-key repeats (it collects a list).
    let mut seen_agent = false;
    let mut seen_switches: Vec<&str> = Vec::new();
    while let Some(arg) = items.next() {
        let mut value = |name: &str| {
            items
                .next()
                .filter(|v| !v.starts_with("--"))
                .cloned()
                .ok_or_else(|| usage(&format!("{name} needs a value")))
        };
        match arg.as_str() {
            "--data-dir" => {
                value("--data-dir")?;
            }
            "--agent" => {
                if seen_agent {
                    return Err(usage("--agent takes one value"));
                }
                seen_agent = true;
                flags.agent = Some(value("--agent")?);
            }
            "--registry-key" => flags.registry_keys.push(value("--registry-key")?),
            "--all" => {
                if seen_switches.contains(&"all") {
                    return Err(usage("--all takes one value"));
                }
                seen_switches.push("all");
                flags.all = true;
            }
            "--no-canary" | "--json" => {
                let name = arg.as_str();
                if seen_switches.contains(&name) {
                    return Err(usage(&format!("{name} takes one value")));
                }
                seen_switches.push(name);
            }
            other if other.starts_with("--data-dir=") => {}
            other if other.starts_with("--") => {
                return Err(usage(&format!("unknown option: {other}")));
            }
            word => flags.words.push(word.to_string()),
        }
    }
    if flags.registry_keys.is_empty() {
        flags.registry_keys = DEFAULT_REGISTRY_KEYS
            .iter()
            .map(|k| k.to_string())
            .collect();
    }
    Ok(flags)
}

fn usage(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "{message} / 用法錯誤。usage: wefton sandbox setup | sandbox prove | sandbox space create|retire --agent <id> | sandbox revoke --all [--registry-key <HKCU key>]... [--data-dir <dir>]"
        ),
        details: [("reason".into(), JsonValue::String("usage".into()))].into(),
    }
}

fn refused(refusal: AclPlanRefusal) -> WeftonError {
    let (en, zh) = refusal_text(refusal.reason);
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en} / {zh}"),
        details: [
            ("reason".into(), JsonValue::String(refusal.reason.into())),
            ("subject".into(), JsonValue::String(refusal.subject)),
        ]
        .into(),
    }
}

fn stores() -> StoreCatalogue {
    StoreCatalogue::new(default_store_roots(&|name| std::env::var(name).ok()))
}

fn data_dir(context: &GlobalContext) -> Result<&Path, WeftonError> {
    if context.data_dir.as_os_str().is_empty() {
        return Err(usage("--data-dir is required"));
    }
    Ok(context.data_dir.as_path())
}

fn emit(out: &mut dyn std::io::Write, value: serde_json::Value) -> Result<(), WeftonError> {
    writeln!(out, "{value}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })
}

fn both(en: &str, zh: &str) -> String {
    format!("{en} / {zh}")
}

pub(crate) fn sandbox(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let flags = parse(argv)?;
    let data = data_dir(context)?;
    let words: Vec<&str> = flags.words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["setup"] => setup(data, &flags, out),
        ["space", "create"] => {
            let agent = flags
                .agent
                .as_deref()
                .ok_or_else(|| usage("--agent is required"))?;
            let stores = stores();
            let planner = |(data, rid): &(String, u32)| -> Result<Vec<AclRow>, WeftonError> {
                let rows = space_rows(data, agent, *rid).map_err(refused)?;
                check_rows(data, &rows, &stores).map_err(refused)?;
                Ok(rows)
            };
            let mut counter = RowCounter::default();
            let report = ops::create_space(data, agent, &planner, &mut counter)?;
            let identities = ops::launch_identities(data, agent, None)?;
            emit(
                out,
                serde_json::json!({
                    "ok": true,
                    "agent": report.agent,
                    "agentSid": report.sid,
                    "space": report.path,
                    "rowsWritten": report.rows_written,
                    "tokenSids": identities_text(&identities),
                    "message": both("Agent space created; its access entries are recorded.", "已建立代理空間並記錄其存取項目。"),
                }),
            )?;
            Ok(ExitCode::Success)
        }
        ["space", "retire"] => {
            let agent = flags
                .agent
                .as_deref()
                .ok_or_else(|| usage("--agent is required"))?;
            let removed = ops::retire_space(data, agent)?;
            emit(
                out,
                serde_json::json!({
                    "ok": true,
                    "agent": agent,
                    "rowsRemoved": removed,
                    "message": both("Agent space deleted; its ledger rows are marked removed.", "已刪除代理空間，帳本紀錄已標記移除。"),
                }),
            )?;
            Ok(ExitCode::Success)
        }
        ["prove"] => crate::win_sandbox_prove::prove(data, out),
        ["revoke"] if flags.all => revoke(data, &flags, out),
        _ => Err(usage("unknown sandbox command")),
    }
}

fn identities_text(identities: &ops::LaunchIdentities) -> serde_json::Value {
    let text =
        |sid: &[u8]| wefton_contracts::win_acl_records::sid_bytes_to_text(sid).unwrap_or_default();
    serde_json::json!({
        "agent": text(&identities.agent),
        "environment": text(&identities.environment),
    })
}

fn setup(
    data: &Path,
    flags: &Flags,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let stores = stores();
    let planner = |facts: &InstallFacts| -> Result<Vec<AclRow>, WeftonError> {
        let ancestors: Vec<AncestorState> = facts
            .ancestors
            .iter()
            .map(|(path, listable)| AncestorState {
                path: path.clone(),
                listable: *listable,
            })
            .collect();
        plan(&AclPlanInput {
            data_dir: &facts.data_dir,
            ancestors: &ancestors,
            agents: &facts.agents,
            logins: &facts.logins,
            registry_keys: &facts.registry_keys,
            stores: &stores,
        })
        .map_err(refused)
    };
    let mut counter = RowCounter::default();
    let report = ops::setup(data, &flags.registry_keys, &planner, &mut counter)?;
    // The same state doctor reports: what is still open after setup (a red path only an
    // administrator can hide, a recorded runtime file that changed) is named here as well.
    let (sandbox, open_item) = sandbox_state(data, true, &flags.registry_keys);
    let message = match open_item {
        None => both(
            "Sandbox identities and access entries are set up.",
            "沙盒身分與存取項目已設定完成。",
        ),
        Some((en, zh)) => both(
            &format!("Sandbox identities and access entries are set up; still open: {en}"),
            &format!("沙盒身分與存取項目已設定完成；尚待處理：{zh}"),
        ),
    };
    emit(
        out,
        serde_json::json!({
            "ok": true,
            "prefix": report.prefix,
            "rowsPlanned": report.rows_planned,
            "rowsWritten": report.rows_written,
            "intentsRecorded": counter.intents,
            "reconcile": {
                "completed": report.reconcile.completed,
                "reapplied": report.reconcile.reapplied,
                "retired": report.reconcile.retired,
            },
            "sandbox": sandbox,
            "message": message,
        }),
    )?;
    Ok(ExitCode::Success)
}

fn revoke(
    data: &Path,
    flags: &Flags,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let report = ops::revoke_all(data, &flags.registry_keys)?;
    let ok =
        report.remaining.is_empty() && report.labels_not_restored.is_empty() && !report.truncated;
    let (en, zh) = if ok {
        (
            "Every wefton access entry was removed; none is left.",
            "已移除所有 wefton 存取項目，沒有殘留。",
        )
    } else {
        wefton_isolation_backends::win_rt_acl::reason_text("acl_revoke_incomplete")
    };
    emit(
        out,
        serde_json::json!({
            "ok": ok,
            "reason": if ok { "acl_revoked" } else { "acl_revoke_incomplete" },
            "rowsRemoved": report.rows_removed,
            "sweptRemoved": report.swept_removed,
            "labelsRestored": report.labels_restored,
            "remaining": report.remaining,
            "labelsNotRestored": report.labels_not_restored,
            "windowEntriesRemoved": report.window_entries_removed,
            "truncated": report.truncated,
            "message": both(en, zh),
        }),
    )?;
    Ok(if ok {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

fn finding_json(finding: &Finding) -> serde_json::Value {
    let target = match &finding.target {
        wefton_contracts::win_acl_records::AclTarget::File(p) => p.clone(),
        wefton_contracts::win_acl_records::AclTarget::RegistryKey(k) => format!("HKCU\\{k}"),
    };
    serde_json::json!({
        "reason": finding.reason,
        "target": target,
        "sid": finding.sid,
        "kind": finding.kind,
        "mask": finding.mask,
        "inherit": finding.inherit,
    })
}

struct RedListDoctor {
    ok: bool,
    en: &'static str,
    zh: &'static str,
    json: serde_json::Value,
}

/// The red-list ledger: launches still holding entries, launches that ended without removing
/// theirs (removed with `--fix`), and records or a ledger folder wefton cannot trust (each
/// refuses every launch until the owner removes it).
fn red_list_doctor(data: &Path, fix: bool) -> RedListDoctor {
    use wefton_isolation_backends::win_red_list;
    let repair = fix.then(|| win_red_list::reconcile(data));
    let audit = win_red_list::audit(data);
    let refusal = |error: &WeftonError| {
        serde_json::json!({
            "reason": error.details.get("reason").and_then(|r| match r {
                JsonValue::String(r) => Some(r.clone()),
                _ => None,
            }),
            "message": error.message,
        })
    };
    let repaired = match &repair {
        Some(Ok(report)) => serde_json::json!({
            "repaired": report.repaired,
            "transferred": report.transferred,
            "kept": report.kept,
            "failed": report.failed,
        }),
        Some(Err(error)) => refusal(error),
        None => serde_json::Value::Null,
    };
    let audit = match audit {
        Ok(audit) => audit,
        Err(error) => {
            return RedListDoctor {
                ok: false,
                en: "The red-list ledger could not be read; launches refuse until it can.",
                zh: "無法讀取紅名單帳本；在可讀取之前啟動都會被拒絕。",
                json: serde_json::json!({ "error": refusal(&error), "fix": repaired }),
            };
        }
    };
    let (ok, en, zh) = if audit.untrusted.is_some() {
        (
            false,
            "The red-list ledger folder is not the owner-only folder wefton creates; launches refuse until the owner removes it.",
            "紅名單帳本資料夾不是 wefton 建立的僅限擁有者資料夾；在擁有者移除它之前啟動都會被拒絕。",
        )
    } else if !audit.damaged.is_empty() {
        (
            false,
            "A red-list ledger record is damaged; launches refuse until the owner removes it.",
            "紅名單帳本有損壞的紀錄；在擁有者移除它之前啟動都會被拒絕。",
        )
    } else if audit.ended > 0 {
        (
            false,
            "A launch ended without removing its red-list entries; run `wefton doctor --fix` (or start a launch) to remove them.",
            "有啟動結束時沒有移除其紅名單項目；請執行 `wefton doctor --fix`（或啟動一次）來移除。",
        )
    } else {
        (true, "", "")
    };
    RedListDoctor {
        ok,
        en,
        zh,
        json: serde_json::json!({
            "present": audit.present,
            "untrusted": audit.untrusted.as_ref().map(|p| p.display().to_string()),
            "running": audit.running,
            "ended": audit.ended,
            "damaged": audit.damaged.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            "fix": repaired,
        }),
    }
}

/// The sandbox half of `doctor` on Windows: the access-entry ledger against the disk and the
/// red-list ledger. With `fix` it removes entries of closed ledger rows and repairs the red
/// list. `registry_keys` empty means the default keys.
pub(crate) struct SandboxDoctor {
    pub(crate) ok: bool,
    pub(crate) acl_ledger: serde_json::Value,
    pub(crate) red_list: serde_json::Value,
    /// Token mode, leader key and the open items the owner can act on.
    pub(crate) sandbox: serde_json::Value,
    pub(crate) message: String,
}

/// The launch mode on this platform: agents run under a restricted token.
const TOKEN_MODE: &str = "restricted";

/// The drift item names the path and the exact reinstall command; the
/// headline keeps the short static text the state tuple carries.
fn drift_message(path: &str, reason: &str) -> (&'static str, &'static str, String, String) {
    let reinstall = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
        .flag("runtime-binary", path)
        .flag_raw("actor", "human:<name>")
        .to_string();
    if reason == "runtime_image_missing" {
        (
            "A recorded runtime file is missing; install the runtime again before it is used.",
            "已記錄的執行環境檔案不見了；使用前請重新安裝該執行環境。",
            format!(
                "A recorded runtime file is missing ({path}); install the runtime again before it is used: {reinstall}."
            ),
            format!(
                "已記錄的執行環境檔案不見了（{path}）；使用前請重新安裝該執行環境：{reinstall}。"
            ),
        )
    } else {
        (
            "A runtime file changed after it was admitted; launches refuse it until the runtime is installed again.",
            "執行環境檔案在核准後被變更；在重新安裝該執行環境之前，啟動都會拒絕它。",
            format!(
                "A runtime file changed after it was admitted ({path}); launches refuse it until the runtime is installed again: {reinstall}."
            ),
            format!(
                "執行環境檔案在核准後被變更（{path}）；在重新安裝該執行環境之前，啟動都會拒絕它：{reinstall}。"
            ),
        )
    }
}

fn sandbox_state(
    data: &Path,
    installed: bool,
    registry_keys: &[String],
) -> (serde_json::Value, Option<(&'static str, &'static str)>) {
    let leader_key = ops::leader_key_state(data);
    let mut open_items = Vec::new();
    let mut first = None;
    if installed && leader_key != "present" {
        let (reason, en, zh) = if leader_key == "missing" {
            (
                "leader_key_missing",
                "The leader key is missing; run `wefton sandbox setup` to create it.",
                "缺少主控端金鑰；請執行 `wefton sandbox setup` 建立。",
            )
        } else {
            (
                "leader_key_unreadable",
                "The leader key cannot be read back; move it aside and run `wefton sandbox setup`.",
                "主控端金鑰無法讀回；請將它移開後執行 `wefton sandbox setup`。",
            )
        };
        open_items.push(serde_json::json!({
            "reason": reason,
            "message": en,
            "message_zh_tw": zh,
        }));
        first = Some((en, zh));
    }
    // Red paths whose access list only an administrator can change: every launch would refuse
    // them, so they are named here with the one elevated command that hides them for good.
    if installed {
        match red_list_needs_admin(data) {
            Ok(found) => {
                let (en, zh) = (
                    "A red-list path can only be hidden by an administrator; run the printed command once as administrator.",
                    "有紅名單路徑只能由系統管理員隱藏；請以系統管理員身分執行一次所列的指令。",
                );
                for (path, command) in found {
                    open_items.push(serde_json::json!({
                        "reason": "redlist_needs_admin",
                        "path": path,
                        "command": command,
                        "message": en,
                        "message_zh_tw": zh,
                    }));
                    first.get_or_insert((en, zh));
                }
            }
            Err(error) => {
                let (en, zh) = (
                    "The red list cannot be applied, so launches refuse; fix the named path first.",
                    "紅名單無法套用，因此啟動會被拒絕；請先處理所列的路徑。",
                );
                let detail = |key: &str| match error.details.get(key) {
                    Some(JsonValue::String(text)) => Some(text.clone()),
                    _ => None,
                };
                open_items.push(serde_json::json!({
                    "reason": detail("reason"),
                    "path": detail("path"),
                    "message": en,
                    "message_zh_tw": zh,
                }));
                first.get_or_insert((en, zh));
            }
        }
    }
    // Red registry keys only an administrator can re-ACL: no agent deny is on them, so they are
    // named with the one elevated command that adds it.
    if installed {
        let environment = ops::probe_launch_sids(data)
            .ok()
            .flatten()
            .map(|(_, environment, _)| environment);
        if let (Some(environment), Ok(keys)) = (
            environment,
            ops::registry_keys_needing_admin(registry_keys_or_default(registry_keys).as_slice()),
        ) {
            let (en, zh) = (
                "A red registry key can only be closed to agents by an administrator; run the printed command once as administrator.",
                "有紅名單登錄機碼只能由系統管理員對代理關閉；請以系統管理員身分執行一次所列的指令。",
            );
            for key in keys {
                open_items.push(serde_json::json!({
                    "reason": "redlist_needs_admin",
                    "path": format!("HKCU\\{key}"),
                    "command": registry_admin_command(&key, &environment),
                    "message": en,
                    "message_zh_tw": zh,
                }));
                first.get_or_insert((en, zh));
            }
        }
    }
    // Recorded runtime images are hashed again: a file that changed after it was admitted is
    // refused at launch, and named here.
    for (path, reason) in wefton_isolation_backends::win_mxc_retained::image_record_drift(data) {
        let (short_en, short_zh, full_en, full_zh) = drift_message(&path, reason);
        open_items.push(serde_json::json!({
            "reason": reason,
            "path": path,
            "message": full_en,
            "message_zh_tw": full_zh,
        }));
        first.get_or_insert((short_en, short_zh));
    }
    (
        serde_json::json!({
            "tokenMode": TOKEN_MODE,
            "leaderKey": leader_key,
            "openItems": open_items,
            "unusedProfiles": unused_profiles(),
        }),
        first,
    )
}

/// Most unused profile folders listed.
const MAX_UNUSED_PROFILES: usize = 64;

/// Profile folders an older build left under `%LOCALAPPDATA%\Packages` (named `wefton-...`).
/// Launches run under the restricted token and never use or open them; they are only listed
/// (the `Packages` folder is read, the profiles are not) so the owner can remove them.
fn unused_profiles() -> Option<Vec<String>> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
    unused_profiles_in(&Path::new(&local).join("Packages"))
}

/// The `wefton-...` folders directly under `packages`, sorted and capped.
/// A missing folder means no leftover profiles (an empty list); any other
/// listing failure refuses the whole answer (`None`, rendered as JSON
/// `null`) rather than a partial list.
fn unused_profiles_in(packages: &Path) -> Option<Vec<String>> {
    let entries = match std::fs::read_dir(packages) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let mut listed = Vec::new();
    for entry in entries {
        listed.push(entry.ok()?);
    }
    let mut found: Vec<String> = listed
        .iter()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("wefton-")
        })
        .map(|entry| shown_path(&entry.path()))
        .collect();
    found.sort();
    found.truncate(MAX_UNUSED_PROFILES);
    Some(found)
}

/// Red objects of this install's launches that only an administrator can hide, each with the
/// elevated command that denies every agent of this install read access for good.
fn red_list_needs_admin(data: &Path) -> Result<Vec<(String, String)>, WeftonError> {
    use wefton_isolation_backends::red_list_rules::CompiledRedList;
    use wefton_isolation_backends::win_red_list::{RedListLaunch, needs_admin};
    let Some((agent, environment, restricting)) = ops::probe_launch_sids(data)? else {
        return Ok(Vec::new());
    };
    let homes: Vec<String> = std::env::var("USERPROFILE")
        .ok()
        .filter(|home| !home.is_empty())
        .into_iter()
        .collect();
    let red = CompiledRedList::compile(&homes, Some(data), None)?;
    let launch = RedListLaunch {
        data_root: data.to_path_buf(),
        homes,
        scope_roots: Vec::new(),
        granted: Vec::new(),
        agent_sid: agent,
        restricting_sids: restricting,
    };
    Ok(needs_admin(&launch, &red)?
        .into_iter()
        .map(|path| (shown_path(&path), admin_command(&path, &environment)))
        .collect())
}

/// The given registry keys, or the default red keys when none are given.
fn registry_keys_or_default(keys: &[String]) -> Vec<String> {
    if keys.is_empty() {
        DEFAULT_REGISTRY_KEYS
            .iter()
            .map(|k| k.to_string())
            .collect()
    } else {
        keys.to_vec()
    }
}

/// The elevated command that denies every agent of this install (environment SID
/// `environment`) read access to the red registry key `HKCU\<key>` for good.
fn registry_admin_command(key: &str, environment: &str) -> String {
    format!(
        "powershell -NoProfile -Command \"$p='HKCU:\\{key}'; $a=Get-Acl $p; $a.AddAccessRule((New-Object System.Security.AccessControl.RegistryAccessRule('{environment}','ReadKey','ContainerInherit','None','Deny'))); Set-Acl $p $a\""
    )
}

/// A path as the owner types it (without the `\\?\` prefix of a resolved path).
pub(crate) fn shown_path(path: &Path) -> String {
    wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(&path.display().to_string())
}

/// The elevated command that denies every agent of this install (environment SID
/// `environment`) read access to `path` for good.
pub(crate) fn admin_command(path: &Path, environment: &str) -> String {
    let inherit = if path.is_dir() { "(OI)(CI)" } else { "" };
    format!(
        "icacls \"{}\" /deny *{environment}:{inherit}(R)",
        shown_path(path)
    )
}

pub(crate) fn doctor_report(
    context: &GlobalContext,
    registry_keys: &[String],
    fix: bool,
) -> Result<SandboxDoctor, WeftonError> {
    let defaults: Vec<String> = DEFAULT_REGISTRY_KEYS
        .iter()
        .map(|k| k.to_string())
        .collect();
    let registry_keys = if registry_keys.is_empty() {
        defaults.as_slice()
    } else {
        registry_keys
    };
    let data = data_dir(context)?;
    let first = ops::audit(data, registry_keys, fix)?;
    let removed = first.orphans_removed;
    // `--fix` reads the ledger back after its repair: what still shows is what is left.
    let report = if fix {
        ops::audit(data, registry_keys, false)?
    } else {
        first
    };
    let unfixed = report.orphans.len() - report.orphans_removed;
    let acl_ok = report.missing.is_empty()
        && unfixed == 0
        && report.unrecorded.is_empty()
        && !report.truncated;
    let red = red_list_doctor(data, fix);
    let (sandbox, open_item) = sandbox_state(data, report.installed, registry_keys);
    let ok = acl_ok && red.ok && open_item.is_none();
    let (en, zh) = if ok {
        (
            "The sandbox access ledger matches the disk.",
            "沙盒存取帳本與磁碟一致。",
        )
    } else if let (true, true, Some(item)) = (acl_ok, red.ok, open_item) {
        item
    } else if acl_ok {
        (red.en, red.zh)
    } else if !report.unrecorded.is_empty() {
        wefton_isolation_backends::win_rt_acl::reason_text("acl_unrecorded_ace")
    } else if unfixed > 0 {
        wefton_isolation_backends::win_rt_acl::reason_text("acl_orphan_ace")
    } else if report.truncated {
        wefton_isolation_backends::win_rt_acl::reason_text("acl_walk_truncated")
    } else {
        wefton_isolation_backends::win_rt_acl::reason_text("space_acl_drift")
    };
    Ok(SandboxDoctor {
        ok,
        acl_ledger: serde_json::json!({
            "installed": report.installed,
            "liveRows": report.live_rows,
            "explicitAces": report.explicit_aces,
            "missing": report.missing.iter().map(finding_json).collect::<Vec<_>>(),
            "orphans": report.orphans.iter().map(finding_json).collect::<Vec<_>>(),
            "orphansRemoved": removed,
            "readBack": fix,
            "unrecorded": report.unrecorded.iter().map(finding_json).collect::<Vec<_>>(),
            "truncated": report.truncated,
        }),
        red_list: red.json,
        sandbox,
        message: both(en, zh),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn quote_runtime_path_in_reinstall_command() {
        let (_, _, en, _) = super::drift_message("C:/a;b/runtime.exe", "runtime_image_missing");
        assert!(en.contains("--runtime-binary 'C:/a;b/runtime.exe'"), "{en}");
    }

    use super::*;

    #[test]
    fn drift_message_names_path_and_reinstall() {
        for reason in ["runtime_image_missing", "runtime_image_changed"] {
            let (_, _, en, zh) = drift_message("/r/runtime.exe", reason);
            assert!(
                en.contains("wefton setup --runtime-binary /r/runtime.exe --actor human:<name>"),
                "{en}"
            );
            assert!(en.contains("/r/runtime.exe"), "{en}");
            assert!(!zh.is_ascii(), "{zh}");
        }
    }

    fn packages(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wefton-unused-profiles-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unused_profiles_lists_only_wefton_folders_sorted() {
        let packages = packages("list");
        std::fs::create_dir_all(packages.join("wefton-b")).unwrap();
        std::fs::create_dir_all(packages.join("wefton-a")).unwrap();
        std::fs::create_dir_all(packages.join("Wefton-C")).unwrap();
        std::fs::create_dir_all(packages.join("other")).unwrap();
        std::fs::write(packages.join("wefton-file.txt"), "not a folder").unwrap();
        let listed = unused_profiles_in(&packages).expect("a listable folder lists");
        assert_eq!(listed.len(), 3, "{listed:?}");
        assert!(listed[0].ends_with("Wefton-C"), "{listed:?}");
        assert!(listed[1].ends_with("wefton-a"), "{listed:?}");
        assert!(listed[2].ends_with("wefton-b"), "{listed:?}");
        std::fs::remove_dir_all(&packages).unwrap();
    }

    #[test]
    fn unused_profiles_is_capped_and_refuses_unlistable_folders() {
        let packages = packages("cap");
        for index in 0..MAX_UNUSED_PROFILES + 5 {
            std::fs::create_dir_all(packages.join(format!("wefton-{index:03}"))).unwrap();
        }
        let listed = unused_profiles_in(&packages).expect("a listable folder lists");
        assert_eq!(listed.len(), MAX_UNUSED_PROFILES);
        // A missing folder means no leftover profiles: an empty list.
        assert_eq!(
            unused_profiles_in(&packages.join("missing")),
            Some(Vec::new())
        );
        // Anything that is not a listable folder refuses the answer (None,
        // rendered as `unusedProfiles: null`).
        let file = packages.join("not-a-folder.txt");
        std::fs::write(&file, "fixture").unwrap();
        assert_eq!(unused_profiles_in(&file), None);
        std::fs::remove_dir_all(&packages).unwrap();
    }
}
