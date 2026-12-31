//! `wefton doctor [--no-canary]`: the setup canary and host checks without
//! changing anything (the scratch workspace is created and removed within the
//! call). `wefton doctor --clean` instead removes the run slices a crash
//! left and says what went.
use crate::app_entry::n01_login::RuntimeLoginHealth;
use crate::app_entry::platform_check::{
    PlatformReport,
    canary::{RedList, TodayRedList},
    faults::Item,
};
use crate::app_entry::sign_in_check::SignIn;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use wefton_isolation_backends::linux_rust_toolchain::RustToolchain;

/// The project at `dir`, if the store knows it: its id and its checks' first
/// words. Nothing here creates anything.
fn project_checks(data_dir: &Path, dir: &Path) -> (Option<String>, Vec<String>) {
    if !data_dir.join("sandbox.json").is_file() {
        return (None, Vec::new());
    }
    let Ok(state) = crate::web_fetch::open_state_ports(data_dir) else {
        return (None, Vec::new());
    };
    let Ok(records) = state.store().list("projects", &|_| true) else {
        return (None, Vec::new());
    };
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    for record in records {
        let repo = match record.fields.get("repo") {
            Some(JsonValue::String(repo)) => Path::new(repo)
                .canonicalize()
                .unwrap_or_else(|_| Path::new(repo).to_path_buf()),
            _ => continue,
        };
        if dir == repo || dir.starts_with(&repo) {
            let words = record
                .fields
                .get("policy")
                .map(crate::app_entry::toolchain_notice::check_words_of_policy)
                .unwrap_or_default();
            return (Some(record.id.clone()), words);
        }
    }
    (None, Vec::new())
}

/// Home tools for the project at the current directory: the installed rows,
/// brought in or why not, the commands the project uses that its sandbox
/// will not find, and the bin entries left out and named.
fn home_tools_report(data_dir: &Path) -> serde_json::Value {
    let home = std::env::home_dir().unwrap_or_else(|| Path::new("/nonexistent").to_path_buf());
    let project = std::env::current_dir().unwrap_or_else(|_| home.clone());
    home_tools_report_at(data_dir, &home, &project)
}

/// [`home_tools_report`] for an explicit home and project.
fn home_tools_report_at(data_dir: &Path, home: &Path, project: &Path) -> serde_json::Value {
    use wefton_isolation_backends::home_view::{PlanMode, TOOL_ROWS, missing_commands, plan};
    let project = project.to_path_buf();
    let (project_id, check_words) = project_checks(data_dir, &project);
    let check_words: Vec<&str> = check_words.iter().map(String::as_str).collect();
    let opened = wefton_isolation_backends::home_openings::for_launch(
        data_dir,
        project_id.as_deref(),
        &|_| false,
    )
    .unwrap_or_default();
    let projects = [project.clone()];
    let turn = plan(home, &projects, &[], &opened, PlanMode::Turn, data_dir);
    let mut rows = Vec::new();
    for status in &turn.rows {
        let Some(row) = TOOL_ROWS.iter().find(|row| row.id == status.id) else {
            continue;
        };
        let mut found = Vec::new();
        let mut absent = Vec::new();
        for folder in row.folders {
            if home.join(folder).is_dir() {
                found.push((*folder).to_owned());
            } else {
                absent.push((*folder).to_owned());
            }
        }
        rows.push(serde_json::json!({
            "id": row.id,
            "usedByProject": status.used_by_project,
            "found": found,
            "absent": absent,
            "reason": status.reason,
            "skippedCaches": status.skipped_caches,
            "doc": row.doc,
        }));
    }
    let missing: Vec<serde_json::Value> =
        missing_commands(&project, home, &check_words, &opened, data_dir)
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "command": tool.command,
                    "row": tool.row,
                    "foundIn": tool.found.as_ref().map(|path| path.display().to_string()),
                    "leftOut": tool.left_out,
                    "rowReason": tool.row_reason,
                })
            })
            .collect();
    let left_out: Vec<serde_json::Value> = turn
        .left_out
        .iter()
        .map(|left| {
            serde_json::json!({
                "name": left.name,
                "reason": left.reason,
            })
        })
        .collect();
    let opening_refusals: Vec<serde_json::Value> = turn
        .opening_refusals
        .iter()
        .map(|refused| {
            let (en, zh) = crate::home_openings::refusal_texts(refused.closed);
            serde_json::json!({
                "path": refused.path.display().to_string(),
                "reason": refused.closed.reason,
                "text": format!("{en} / {zh}"),
            })
        })
        .collect();
    let report = serde_json::json!({
        "rows": rows,
        "missing": missing,
        "leftOut": left_out,
        "openingRefusals": opening_refusals,
        "scope": wefton_cli::ui_text::pick(
            "Home tools for the project at the current directory: installed rows only, brought_in at /opt/wefton/tools in sandboxes, read-only, with the private bin folder on PATH after wefton's own commands. not_used_by_project means no marker, check or script asks for the row. red_listed and not_checked folders stay out. Opened folders appear under /host.",
            "目前目錄專案的家目錄工具：僅列已安裝的列，brought_in 者以唯讀出現在沙箱的 /opt/wefton/tools，專用 bin 資料夾排在 wefton 自身指令之後的 PATH 上。not_used_by_project 表示無標記、檢查或指令稿要求該列。red_listed 與 not_checked 的資料夾不會進入。已開放的資料夾出現在 /host 下。",
        ),
    });
    report
}

/// Whether wefton's own sign-in file is present for `runtime` under
/// `<data_dir>/logins/<vendor>/`, with valid rights (`0700` dir, `0600` file,
/// no symlinks). `None` where the runtime has no built-in login store.
pub(crate) fn login_present_in(runtime: &str, data_dir: &Path) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        wefton_execution_ports::person_login::wefton_login(runtime, data_dir)?;
        match wefton_isolation_backends::login_holder::check_rights(data_dir, runtime) {
            Ok(present) => Some(present),
            Err(_) => Some(false),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let files = wefton_execution_ports::person_login::wefton_login_files(runtime, data_dir)?;
        Some(files.into_iter().any(|path| path.is_file()))
    }
}

fn registered(
    context: &wefton_feature_ports::commands::GlobalContext,
    report: &mut PlatformReport,
) -> Vec<serde_json::Value> {
    let data = context.data_dir.as_path();
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer,
    };
    use wefton_contracts::proto_vocab::PluginState;
    if !data.join("runtimes").exists() {
        return vec![];
    }
    // The stored catalog for startability verdicts, when this folder
    // was set up (never create a store from doctor). Rows a replaced
    // binary or a changed sign-in left behind read as no list, like
    // the launch judges them.
    let catalog: Vec<CatalogRow> = if data.join("sandbox.json").is_file() {
        crate::web_fetch::open_state_ports(data)
            .ok()
            .and_then(|state| {
                let row = state.store().get("model-policy", "policy").ok().flatten()?;
                let policy = wefton_model_rules::model_policy::decode_model_policy(
                    &wefton_foundation::core_error::JsonValue::Object(row.fields),
                )
                .ok()?;
                let live = crate::app_entry::live_efforts::retain_current_entries(
                    policy.catalog,
                    state.as_ref(),
                );
                Some(
                    live.into_iter()
                        .map(|entry| CatalogRow {
                            model: entry.model,
                            cli_id: entry.cli_id,
                            efforts: entry.efforts,
                            namespace: entry.cli,
                        })
                        .collect(),
                )
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data);
    let Ok(fs) = fs else {
        report.faults.push(Item::new(
            "runtime_registry_unavailable",
            "Cannot load the runtime registry",
        ));
        return vec![];
    };
    let Ok(rows) = wefton_plugins::registry::n01_registry_file::inventory(&fs) else {
        report.faults.push(Item::new(
            "runtime_registry_unavailable",
            "Cannot load the runtime registry",
        ));
        return vec![];
    };
    let sign_in = sign_in_health(data);
    let entries: Vec<serde_json::Value> = rows
        .into_iter()
        .filter(|row| row.state == PluginState::Ready)
        .map(|row| {
            let executable = row.path.as_deref().map(Path::new).filter(|path| {
                path.is_absolute()
                    && std::fs::symlink_metadata(path)
                        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            });
            let matches_digest = executable.map(|path| {
                crate::app_entry::host_pin::pin(path).is_ok_and(|pin| pin.hash() == row.digest)
            });
            if executable.is_none() {
                report
                    .faults
                    .push(Item::new("runtime_binary_unavailable", &row.id));
            } else if matches_digest == Some(false) {
                report
                    .faults
                    .push(Item::new("runtime_digest_unverified", &row.id));
            }
            let login = login_present_in(&row.id, data);
            // Whether this runtime can start a worker: the one start
            // function over the same facts doctor just probed.
            let (can_start, default_model, start_reason, start_repair) = match answer(&StartQuery {
                runtime: &row.id,
                role: "worker",
                os: std::env::consts::OS,
                model: None,
                effort: None,
                network: None,
                machine: MachineFacts {
                    program_admitted: Some(executable.is_some() && matches_digest == Some(true)),
                    signed_in: login,
                    full_network_verified: None,
                    admitted_identity: None,
                },
                catalog: &catalog,
                acp: wefton_contracts::acp_live_facts::acp_input_for(
                    std::env::consts::OS,
                    &row.id,
                    None,
                    &catalog,
                    None,
                ),
                agent: None,
            }) {
                StartAnswer::Launch(launch) => (true, launch.default_model, None, None),
                StartAnswer::Refused(refusal) => {
                    (false, None, Some(refusal.reason), refusal.repair)
                }
            };
            let mut entry = serde_json::json!({
                "runtime": row.id,
                "version": row.plugin_version,
                "executablePresent": executable.is_some(),
                "matchesRegisteredDigest": matches_digest,
                "loginFilePresent": login,
                "canStart": can_start,
                "defaultModel": default_model,
                "startReason": start_reason,
                "startRepair": start_repair,
            });
            let (age, wait) = crate::app_entry::runtime_reporting::version_wait(
                &fs,
                data,
                &row,
                std::time::SystemTime::now(),
            );
            entry["versionAgeDays"] = age.map_or(serde_json::Value::Null, Into::into);
            entry["updateWaits"] = wait;
            if matches_digest == Some(true) {
                crate::app_entry::runtime_reporting::doctor_health(data, &row.id, &mut entry);
            }
            if let Some(last_exit) =
                crate::app_entry::early_exit_log::latest_for_doctor(data, &row.id)
            {
                entry["lastEarlyExit"] = last_exit;
            }
            // For the runtimes with a holder sign-in: whether the
            // holder file is plain JSON (seats are seeded from it one
            // way; nothing comes back). Also surface wrong folder/file
            // rights and unknown refresh field names.
            #[cfg(target_os = "linux")]
            if let Err(err) = wefton_isolation_backends::login_holder::check_rights(data, &row.id) {
                entry["signInRightsError"] = err.message().into();
            }
            #[cfg(target_os = "linux")]
            if let Some(plain) =
                wefton_isolation_backends::login_holder::holder_is_plain_json(data, &row.id)
            {
                entry["signInFileIsPlainJson"] = plain.into();
            }
            // Point 4: a refresh field under an unknown name
            // gets one line here and one in the log, no more. Names
            // only; never a value.
            #[cfg(target_os = "linux")]
            {
                let unknown =
                    wefton_isolation_backends::login_holder::holder_unknown_refresh(data, &row.id);
                if !unknown.is_empty() {
                    entry["signInRefreshFieldUnknownName"] = unknown.join(", ").into();
                }
            }
            if row.id.starts_with("unverified.") {
                let confirmed = crate::app_entry::runtime_launch::load_admission(data, &row.id)
                    .is_ok_and(|admission| {
                        wefton_contracts::runtime_list::community::network_confirmed(
                            &admission.record,
                        )
                    });
                entry["community"] = if confirmed {
                    "community, not verified, network: project"
                } else {
                    "community, not verified, network: none (not confirmed)"
                }
                .into();
            }
            if row.id == "google.agy" {
                entry["loginCheck"] = wefton_cli::ui_text::pick(
                    "Native antigravity login --status during setup only.",
                    "僅在設定期間透過原生 antigravity login --status 檢查。",
                )
                .into();
            }
            if row.id == "pi.pi" {
                entry["loginCheck"] = wefton_cli::ui_text::pick(
                    "Sign-in is a stored API route (`wefton api-route list`), not a login file.",
                    "登入是已儲存的 API 路由（`wefton api-route list`），不是登入檔案。",
                )
                .into();
            } else {
                // Checked (admitted) but its sign-in was not checked:
                // say so, instead of leaving the field out.
                entry["signIn"] = sign_in
                    .as_ref()
                    .and_then(|health| sign_in_entry(data, health, &row.id))
                    .unwrap_or_else(|| serde_json::json!({"state": "not_checked"}));
            }
            entry
        })
        .collect::<Vec<_>>();
    // Report only registered or downloaded tools. The same receipt, executable,
    // list and pin as login determine what can actually run.
    let mut rows = entries;
    for (id, _, _) in wefton_contracts::runtime_list::aliases::LOGIN_TOOLS {
        if !rows.iter().any(|row| row["runtime"] == id)
            && crate::app_entry::n01_setup::newest_present_fetched(data, id).is_none()
        {
            continue;
        }
        let vendor = crate::login_command::observe(data, id);
        let state = vendor.state();
        let answer = crate::app_entry::readiness::assess(context, Some(vendor.need));
        if let Some(row) = rows.iter_mut().find(|row| row["runtime"] == id) {
            row["state"] = state.into();
            if vendor.admitted && row["signIn"]["state"] == "expired" {
                let login = crate::app_entry::readiness::Need::Login(id.to_owned());
                let login = crate::app_entry::readiness::assess(context, Some(login));
                row["signIn"]["next"] = login.command.clone().into();
                row["next"] = login.command.into();
            } else {
                row["next"] = answer.command.into();
            }
            if !vendor.admitted {
                row["canStart"] = false.into();
                // Keep the cause when the sandbox couldn't check a
                // registered session. The program state is on the row.
                if row["signIn"]["reason"].is_null() {
                    row["signIn"] = serde_json::json!({"state":state});
                }
            }
        } else if state != "not_installed" {
            rows.push(serde_json::json!({
                "runtime":id, "version":vendor.version, "executablePresent":true,
                "matchesRegisteredDigest":false, "canStart":false,
                "state":state,"signIn":{"state":state},"next":answer.command,
            }));
        }
    }
    rows
}

/// What the witness scan proved about one runtime: the newest
/// completed turn's time, or only that completed turns exist.
enum TurnWitness {
    Timed(String, u64),
    Worked,
}

/// The newest completed turn of one runtime across all projects. Bounded
/// scans; unreadable, no witness. A project past the match bound still
/// proves the vendor worked — only its newest time stays unknown — so
/// the scan never discards a whole project's evidence.
fn last_successful_turn(data: &Path, runtime: &str) -> Option<TurnWitness> {
    use wefton_state_ports::store::Bounded;
    let state = crate::web_fetch::open_state_ports(data).ok()?;
    let Bounded::Complete(projects) = state
        .store()
        .list_bounded("projects", &|_| true, 256, 4096)
        .ok()?
    else {
        return None;
    };
    let mut best: Option<(String, u64)> = None;
    let mut worked = false;
    for project in projects {
        let store = state.project_store(&project.id).ok()?;
        let scan = store.list_bounded(
            wefton_feature_ports::launch_judge::RUN_RECORDS,
            &|row| {
                matches!(row.fields.get("runtimeId"), Some(JsonValue::String(id)) if id == runtime)
                    && matches!(row.fields.get("action"), Some(JsonValue::String(action)) if action == "send_turn")
                    && matches!(row.fields.get("status"), Some(JsonValue::String(status)) if status == "completed")
            },
            256,
            20_000,
        );
        let turns = match scan {
            Ok(Bounded::Complete(turns)) => turns,
            Ok(Bounded::Exceeded { matches_seen, .. }) => {
                worked = worked || matches_seen > 0;
                continue;
            }
            Err(_) => continue,
        };
        for turn in turns {
            let Some(JsonValue::String(at)) = turn.fields.get("at") else {
                continue;
            };
            let Some(secs) = wefton_foundation::runtime_time::parse_iso_time(at)
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|ago| ago.as_secs())
            else {
                continue;
            };
            if best.as_ref().is_none_or(|(_, won)| secs > *won) {
                best = Some((at.clone(), secs));
            }
        }
    }
    if let Some((at, secs)) = best {
        Some(TurnWitness::Timed(at, secs))
    } else if worked {
        Some(TurnWitness::Worked)
    } else {
        None
    }
}

fn sign_in_health(data: &Path) -> Option<RuntimeLoginHealth> {
    Some(RuntimeLoginHealth::new(
        crate::web_fetch::open_state_ports(data).ok()?,
        std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        std::sync::Arc::new(wefton_process::clock::NativeClock),
        data.to_path_buf(),
    ))
}

fn sign_in_entry(
    data: &Path,
    health: &RuntimeLoginHealth,
    runtime: &str,
) -> Option<serde_json::Value> {
    Some(match health.runtime_sign_in(runtime)? {
        SignIn::Ok => serde_json::json!({"state": "ok"}),
        SignIn::Expired => serde_json::json!({
            "state": "expired",
        }),
        SignIn::Unchecked(why) => {
            let mut entry = why.json(runtime);
            entry["state"] = "not_checked".into();
            // The last successful turn is the better witness (live 12-28:
            // doctor doubted vendors whose turns all succeeded).
            match last_successful_turn(data, runtime) {
                Some(TurnWitness::Timed(at, secs)) => {
                    let clock = wefton_foundation::local_time::local_hhmm(secs);
                    entry["workedAt"] = at.into();
                    entry["witness"] = format!("worked at {clock}").into();
                    entry["witness_zh_tw"] = format!("{clock} 時仍可運作").into();
                }
                Some(TurnWitness::Worked) => {
                    entry["witness"] = "worked (latest time unknown)".into();
                    entry["witness_zh_tw"] = "曾運作（最新時間未知）".into();
                }
                None => {}
            }
            if let Some(last) = crate::app_entry::early_exit_log::read(data, runtime)
                && last.get("method").and_then(serde_json::Value::as_str) == Some("login-check")
            {
                if let Some(code) = last.get("exitCode").filter(|v| !v.is_null()) {
                    entry["exitCode"] = code.clone();
                }
                if let Some(tail) = last.get("stderrTail").filter(|v| !v.is_null()) {
                    entry["stderrTail"] = tail.clone();
                }
            }
            entry
        }
        SignIn::NoCheck => return None,
    })
}

fn rust_projection(data: &Path, installed: Option<RustToolchain>) -> Option<(bool, bool)> {
    let workspace = std::env::current_dir().ok()?;
    let masks = TodayRedList.red_paths(data).ok()?;
    let projected = installed.and_then(|tools| {
        tools.project(
            &workspace,
            Some(data),
            masks.iter().map(|m| (m.path.as_path(), m.directory)),
        )
    });
    Some((
        projected.is_some(),
        projected.is_some_and(|tools| tools.has_public_cache()),
    ))
}

/// What of the project in the current folder agents do not see, or why none would start.
fn hidden_from_agents() -> Option<serde_json::Value> {
    use wefton_isolation_backends::project_view;
    let folder = std::env::current_dir().ok()?;
    if !folder.join(".git").exists() {
        return None;
    }
    match project_view::hidden(&folder) {
        Ok(found) => project_view::notice(&found).map(Into::into),
        Err(refusal) => Some(project_view::refusal_line(&refusal).into()),
    }
}

/// Paid API key variables set on this host, by name only. No child gets them.
fn ignored_paid_keys() -> Option<serde_json::Value> {
    let names: Vec<&str> = wefton_contracts::child_env::PAID_KEY_NAMES
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
        .collect();
    (!names.is_empty()).then(|| {
        serde_json::json!({
            "names": names,
            "message": wefton_cli::ui_text::pick(
                "wefton ignores these variables: tools run on their own sign-in, so no API key is billed by accident.",
                "wefton 會忽略這些變數：工具使用各自的登入，不會意外以 API 金鑰計費。",
            ),
        })
    })
}

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Rows an old store already had against the review "only one"
/// constraints when it was opened: the store opened all the same and
/// recorded them. `None` when every store below the data folder is clean.
/// Bounded: at most 50 rows are listed, with the total beside them.
fn review_violations_report(data_dir: &Path) -> Option<serde_json::Value> {
    let mut dirs = vec![data_dir.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(data_dir.join("projects")) {
        let mut projects: Vec<_> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        projects.sort();
        dirs.extend(projects);
    }
    let mut rows = Vec::new();
    for dir in &dirs {
        let Ok(violations) = wefton_storage::st_store::review_constraint_violations(dir) else {
            continue;
        };
        let store = dir
            .strip_prefix(data_dir)
            .map(|rel| {
                if rel.as_os_str().is_empty() {
                    "global".to_owned()
                } else {
                    rel.display().to_string()
                }
            })
            .unwrap_or_else(|_| "global".to_owned());
        rows.extend(violations.into_iter().map(|v| {
            serde_json::json!({
                "store": store,
                "collection": v.collection,
                "id": v.id,
                "violated": v.violated,
            })
        }));
    }
    if rows.is_empty() {
        return None;
    }
    rows.sort_by(|a, b| {
        a["store"]
            .as_str()
            .cmp(&b["store"].as_str())
            .then_with(|| a["violated"].as_str().cmp(&b["violated"].as_str()))
            .then_with(|| a["collection"].as_str().cmp(&b["collection"].as_str()))
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    let total = rows.len();
    rows.truncate(50);
    Some(serde_json::json!({
        "total": total,
        "rows": rows,
        "message": wefton_cli::ui_text::pick(
            "These rows already broke a review only-once rule when their store was opened; the store stayed open and recorded them. Remove the duplicates to re-arm the rule.",
            "這些資料列在所屬存放區開啟時已違反審查的唯一性規則；存放區照常開啟並記下它們。請移除重複的列以重新啟用規則。",
        ),
    }))
}

/// Libraries whose keyword index has structural gaps: chunks without an
/// FTS row, or FTS rows without a chunk. `None` when every library is
/// whole. The next index write repairs a gap; `doctor` only names it.
fn library_keyword_gaps_report(data_dir: &Path) -> Option<serde_json::Value> {
    let mut libraries = Vec::new();
    let Ok(entries) = std::fs::read_dir(data_dir.join("libraries")) else {
        return None;
    };
    let mut dirs: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    for dir in dirs {
        let db = dir.join("library.db");
        let Some((missing, orphan)) = wefton_library::keyword::fts_gap_counts_at(&db) else {
            continue;
        };
        if missing == 0 && orphan == 0 {
            continue;
        }
        libraries.push(serde_json::json!({
            "library": dir.file_name().map(|n| n.to_string_lossy().into_owned()),
            "chunksMissingIndex": missing,
            "indexWithoutChunk": orphan,
        }));
    }
    if libraries.is_empty() {
        return None;
    }
    let total = libraries.len();
    libraries.truncate(50);
    Some(serde_json::json!({
        "total": total,
        "libraries": libraries,
        "message": wefton_cli::ui_text::pick(
            "These libraries have keyword index rows missing; keyword search may miss their files. The next index write repairs them.",
            "這些資料庫的關鍵字索引有缺漏；關鍵字搜尋可能找不到它們的檔案。下次寫入索引時會修復。",
        ),
    }))
}

/// Whether this binary can be its own browser: the published program with
/// the engine linked in is ready; a build without it says so with the
/// reason, without failing the host checks.
fn browser_report(embedded: bool) -> serde_json::Value {
    if embedded {
        serde_json::json!({
            "ready": true,
            "engine": crate::browser_embedded::ENGINE_NAME,
        })
    } else {
        serde_json::json!({
            "ready": false,
            "reason": "browser_not_built_in",
            "message": wefton_cli::ui_text::pick(
                "This wefton was built without its browser. Install the published wefton program to get the built-in browser.",
                "這個 wefton 沒有內建瀏覽器。請安裝正式發佈的 wefton 程式以取得內建瀏覽器。",
            ),
        })
    }
}

/// Whether an agent can use the desktop: ready, or what is missing.
/// There is no variant to choose: the desktop is there when the machine
/// has its system programs, else one sentence naming the package.
fn desktop_line_with(missing: &[&str]) -> serde_json::Value {
    let mut line = wefton_desktop::packages::readiness(missing);
    if line["state"] == "ready" {
        line["message"] = "Desktop is ready.".into();
        line["message_zh_tw"] = "桌面已就緒。".into();
    } else {
        let packages = missing.join(", ");
        line["message"] = format!("Missing desktop packages: {packages}").into();
        line["message_zh_tw"] = format!("缺少桌面套件：{packages}").into();
    }
    line
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut run_canary = true;
    let mut clean = false;
    // argv[0] is the command word itself.
    let mut items = argv.iter().skip(1);
    while let Some(arg) = items.next() {
        match arg.as_str() {
            "--json" => {}
            "--clean" | "clean" => {
                clean = true;
                run_canary = false;
            }
            option
                if option.strip_prefix("--").is_some_and(|name| {
                    use wefton_feature_ports::commands::flags::{DOCTOR, find};
                    find(DOCTOR, name).is_some_and(|flag| flag.value.is_none())
                }) =>
            {
                run_canary = false;
            }
            "--data-dir" => {
                items.next();
            }
            other if other.starts_with("--data-dir=") => {}
            other => {
                return Err(super::unknown_doctor_option(other));
            }
        }
    }
    if clean {
        return clean_pool_slices(out);
    }
    let json = argv.iter().any(|arg| arg == "--json");
    let terminal = crate::app_entry::readiness::terminal(json);
    if !terminal && run_canary && !crate::app_entry::platform_check::canary_refused() {
        let lang = wefton_cli::ui_text::lang();
        wefton_foundation::eprintln_clean!(
            "{}",
            crate::app_entry::setup_flow::sandbox_probe_line(&lang, "[doctor]", "[doctor]")
        );
    }
    let mut report = crate::app_entry::platform_check::for_doctor(&context.data_dir, run_canary);
    let registered = registered(context, &mut report);
    let registered_rows = registered.clone();
    let dns = super::dns_probe_report();
    let (dns_en, dns_zh) = dns.outcome.text();
    let installed = RustToolchain::installed();
    let rust_available = installed.is_some();
    let projection = if run_canary {
        rust_projection(&context.data_dir, installed)
    } else {
        None
    };
    let mut summary = serde_json::json!({
        "ok": report.ok(),
        "turn": {
            "registered": registered,
            "modelCalled": false,
            "scope": wefton_cli::ui_text::pick(
                "Host and sandbox checks only. Launch rechecks the runtime list, executable digest, login mounts and process tree. A login file does not confirm a live session.",
                "僅限主機與沙箱檢查。啟動時會重新檢查執行階段清單、執行檔摘要、登入掛載與處理程序樹。登入檔案不等於有效的工作階段。",
            )
        },
        "dns": {
            "host": dns.host,
            "outcome": dns.outcome.code(),
            "message": dns_en,
            "message_zh_tw": dns_zh,
        },
        "rustToolchain": {
            "available": rust_available,
            "projectable": projection.map(|(tools,_)|tools),
            "publicCacheProjected": projection.map(|(_,cache)|cache),
            "scope": wefton_cli::ui_text::pick(
                "Projection plan for a Cargo.toml workspace at the current directory. Cargo runs offline. Cached crates may be incomplete. Null means unchecked.",
                "目前目錄 Cargo.toml 工作區的投影計畫。Cargo 以離線模式執行，快取的 crates 可能不完整。Null 表示未檢查。",
            ),
            "reason": if rust_available { "rust_toolchain_available" } else { "rust_toolchain_missing" },
            "message": if rust_available {
                wefton_cli::ui_text::pick("Host Rust toolchain available.", "主機已有 Rust 工具鏈。")
            } else {
                wefton_cli::ui_text::pick("The host has no Rust toolchain.", "主機沒有 Rust 工具鏈。")
            },
        },
        "homeTools": home_tools_report(&context.data_dir),
        "browser": browser_report(crate::browser_embedded::embedded()),
    });
    summary["parts"] = crate::doctor_parts::report(&context.data_dir, &registered_rows);
    summary["projectNetworks"] = crate::app_entry::n01_status::project_networks(&context.data_dir);
    if let Some(reads) = usage_reads_report(&context.data_dir) {
        summary["usageReads"] = reads;
    }
    // What a Full-network turn reaches on this computer: loopback servers
    // always, abstract-socket services (desktop, session bus, other services
    // of the same user) only where the kernel cannot scope them. The probe
    // is the launch's own, so doctor and the launch cannot say different
    // things.
    #[cfg(target_os = "linux")]
    {
        let scoped = wefton_isolation_backends::desktop_launch::landlock_scoping_available();
        summary["sharedNetwork"] = serde_json::json!({
            "abstractSocketScope": scoped,
            "message": if scoped {
                "Full-network turns reach loopback servers; abstract-socket services outside the turn such as desktop, session bus and other services of the same user are cut off."
            } else {
                "Full-network turns reach loopback servers and abstract-socket services such as desktop, session bus and other services of the same user on this computer."
            },
            "message_zh_tw": if scoped {
                "完整網路的回合可連上 loopback 伺服器；回合外的抽象 socket 服務（例如桌面、工作階段匯流排及同一使用者的其他服務）已被隔離。"
            } else {
                "完整網路的回合可連上這台電腦的 loopback 伺服器，以及桌面、工作階段匯流排等同一使用者的其他抽象 socket 服務。"
            },
        });
        if let Some(warning) = abstract_socket_warning(scoped) {
            summary["abstractSocketWarning"] = warning;
        }
    }
    // So that a slow launch explains itself: the steps of the last one.
    let steps = wefton_isolation_backends::launch_record::last_launch(&context.data_dir);
    if let Some(object) = summary.as_object_mut()
        && !steps.is_empty()
    {
        object.insert(
            "lastLaunchStepsMs".into(),
            serde_json::Value::Object(
                steps
                    .into_iter()
                    .map(|(name, ms)| (name, ms.into()))
                    .collect(),
            ),
        );
    }
    if let Some(hidden) = hidden_from_agents() {
        summary["hiddenFromAgents"] = hidden;
    }
    let found = crate::app_entry::readiness::checked(
        context,
        &report,
        (context.data_source == "broken-pointer")
            .then(|| crate::app_entry::readiness::Need::Platform("pointer".into())),
    );
    let caches = wefton_host_state::cargo_targets::cache_reports(&context.data_dir);
    let copies = copies_report(&context.data_dir);
    if let Some(object) = summary.as_object_mut() {
        if !caches.is_empty() {
            object.insert("buildCache".into(), caches.into());
        }
        if let Some(copies) = copies {
            object.insert("copies".into(), copies);
        }
        object.extend(
            report
                .json_fields_for(&found.command, context, |id| {
                    let row = registered_rows.iter().find(|row| row["runtime"] == id)?;
                    Some((row["state"].as_str()?, row["next"].as_str()?))
                })
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        );
    }
    let desktop = wefton_desktop::packages::missing_packages();
    summary["desktop"] = desktop_line_with(&desktop);
    #[cfg(target_os = "linux")]
    if !wefton_host_state::run_locks::supports_locks(&context.data_dir) {
        summary["installLocks"] = serde_json::json!({
            "ok": false,
            "reason": "install_lock_unsupported",
            "message": wefton_cli::ui_text::pick(
                "This file system has no OFD locks: turns run unprotected, and switches, updates, uninstalls and version clean-ups are refused.",
                "此檔案系統沒有 OFD 鎖：回合在無保護下執行，並拒絕切換、更新、解除安裝與版本清理。",
            ),
        });
    }
    // A setup that went on without the project's git facts says so again here: the sentence
    // from the evidence, with what helps. Absent otherwise, so the usual report is untouched.
    if let Some(object) = summary.as_object_mut()
        && let Ok(bytes) = std::fs::read(context.data_dir.join("sandbox/git-metadata.json"))
        && let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(sentence) = meta.get("git_unreadable").and_then(|value| value.as_str())
    {
        object.insert(
            "projectGit".into(),
            serde_json::json!({"ok": false, "message": sentence}),
        );
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    if let Some((en, zh)) = crate::data_mark::unsafe_place(&context.data_dir, Path::new(&home)) {
        summary["dataFolder"] = serde_json::json!({
            "warning": format!("The data folder is a poor place: {en}. wefton keeps working; uninstall removes nothing from it."),
            "warning_zh_tw": format!("資料目錄的位置不適當：{zh}。wefton 照常運作；解除安裝不會移除其中任何項目。"),
        });
    }
    // What is in the data folder and is not wefton's: an uninstall leaves it where it is.
    if crate::data_mark::is_made_by_wefton(&context.data_dir) {
        let mut other: Vec<String> = std::fs::read_dir(&context.data_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                name != crate::data_mark::MARK
                    && name != "installed"
                    && wefton_foundation::data_layout::class(name)
                        == wefton_foundation::data_layout::Class::User
            })
            .collect();
        other.sort();
        if !other.is_empty() {
            summary["dataFolderOther"] = other.into();
        }
    }
    let pointer = (context.data_source == "broken-pointer")
        .then(|| wefton_host_state::core_locations::resolve_data_dir(None).err())
        .flatten();
    if let Some(error) = &pointer {
        summary["ok"] = false.into();
        summary["pointerFile"] = serde_json::json!({ "ok": false, "message": error.message });
    }
    // The store itself, opened read-only: a database even reads need a newer
    // wefton for, or one that fails its schema and integrity checks, makes
    // the whole report not ok. Absent when there is no database yet.
    if context.data_dir.join("wefton.db").is_file()
        && let Err(error) = wefton_storage::st_store::check_store_readable(&context.data_dir)
    {
        summary["ok"] = false.into();
        summary["store"] = serde_json::json!({ "ok": false, "message": error.message });
    }
    // When wefton itself runs kernel-confined (no_new_privs with a
    // seccomp filter, as in a hardened systemd unit), say so: the
    // runner refuses person commands in such a place, so the unit must
    // not combine NoNewPrivileges=yes with SystemCallFilter=.
    if wefton_cli::sandbox_role::kernel_confined_here() {
        summary["confinement"] = serde_json::json!({
            "confined": true,
            "message": "wefton itself runs kernel-confined here (no_new_privs with a seccomp filter, as in a hardened systemd unit); the runner refuses person commands in such a place. Run wefton from an ordinary terminal or unit.",
            "message_zh_tw": "wefton 在此處處於核心層隔離（no_new_privs 加 seccomp 過濾器，例如加強過的 systemd unit）；runner 在這種地方會拒絕人員指令。請在一般的終端機或服務單元中執行 wefton。",
        });
    }
    // "ok" says the host checks ran clean; "ready" says that nothing is missing.
    summary["ready"] = found.ready().into();
    if !found.ready() || found.next_hint.is_some() {
        summary["next"] = found.command.as_str().into();
    }
    if let Some(hint) = found.next_hint {
        summary["nextHint"] = hint.into();
    }
    if let Some(part) = found.not_known {
        summary["notKnown"] = serde_json::json!([part]);
    }
    // Journals are never deleted for size; above 64 MiB doctor says how
    // big they are and which project holds most of it, in both languages.
    #[cfg(target_os = "linux")]
    {
        use crate::commands::dispatch::dispatch_command::retention;
        let sizes = retention::journal_sizes(&context.data_dir);
        if let Some((en, zh)) = retention::journal_size_note(&sizes) {
            let files: serde_json::Map<String, serde_json::Value> = sizes
                .files
                .iter()
                .map(|(name, bytes)| (name.clone(), (*bytes).into()))
                .collect();
            summary["journals"] = serde_json::json!({
                "bytes": files,
                "message": en,
                "message_zh_tw": zh,
            });
        }
    }
    let left = crate::runner_left_over::of_data_dir(&context.data_dir);
    if !left.is_empty() {
        summary["endedNotCleared"] = left.into();
    }
    // Report systemd user manager availability and lingering status (read-only).
    #[cfg(target_os = "linux")]
    {
        summary["runnerSupervision"] = runner_supervision_json();
        if let Some(programs) = runner_program_check(&context.data_dir) {
            summary["runnerPrograms"] = programs;
        }
    }
    if let (Some(object), Some(ignored)) = (summary.as_object_mut(), ignored_paid_keys()) {
        object.insert("ignoredVariables".into(), ignored);
    }
    // What setup tried per runtime, in order: the attempts file setup
    // fetch and first-use setup record. Absent when nothing tried yet.
    let attempts = crate::app_entry::setup_attempts::read_attempts(&context.data_dir);
    if !attempts.is_empty()
        && let Some(object) = summary.as_object_mut()
    {
        let rendered: serde_json::Map<String, serde_json::Value> = attempts
            .into_iter()
            .map(|(runtime, entries)| {
                let rows: Vec<serde_json::Value> = entries
                    .into_iter()
                    .map(|attempt| {
                        serde_json::json!({
                            "at": attempt.at,
                            "kind": attempt.kind,
                            "version": attempt.version,
                            "address": attempt.address,
                            "outcome": attempt.outcome,
                        })
                    })
                    .collect();
                (runtime, serde_json::Value::Array(rows))
            })
            .collect();
        object.insert("setupAttempts".into(), serde_json::Value::Object(rendered));
    }
    if let (Some(object), Some(routes)) = (
        summary.as_object_mut(),
        crate::app_entry::n01_status::api_routes_status(&context.data_dir),
    ) {
        object.insert("apiRoutes".into(), routes);
    }
    let mut concurrency = String::new();
    if let Some(notice) = super::ignored_settings(&context.data_dir, &mut concurrency) {
        summary["ignoredSettings"] = serde_json::Value::String(notice);
    }
    if let (Some(object), Some(violations)) = (
        summary.as_object_mut(),
        review_violations_report(&context.data_dir),
    ) {
        object.insert("reviewConstraintViolations".into(), violations);
    }
    if let (Some(object), Some(gaps)) = (
        summary.as_object_mut(),
        library_keyword_gaps_report(&context.data_dir),
    ) {
        object.insert("libraryKeywordGaps".into(), gaps);
    }
    if let Some(reply_retention) =
        crate::app_entry::status_storage::reply_retention(&context.data_dir)
    {
        summary["replyRetention"] = serde_json::from_str(
            &wefton_storage::st_audit_log::canonical_json(&reply_retention),
        )
        .expect("canonical report JSON");
    }
    // Run slices a crash left slow every sandbox start (the manager
    // scans every sibling): above fifty the doctor says how many stand.
    if let Some(count) = wefton_isolation_backends::bwrap_launch::count_pool_slices()
        && count > 50
    {
        summary["poolSlices"] = serde_json::json!({
            "count": count,
            "message": format!("{count} run slices are loaded; the doctor cleaning flag (--clean) removes the unused ones"),
            "message_zh_tw": format!("已載入 {count} 個執行切片；doctor 的清理旗標（--clean）會移除未使用的切片"),
        });
    }
    summary["runnerConcurrency"] = concurrency.clone().into();
    let screen = terminal.then(|| {
        // Its checks first, then the one next step.
        let lang = wefton_cli::ui_text::lang();
        format!(
            "{}\n{concurrency}\n{}",
            crate::app_entry::platform_check::faults::human_checks(
                &report.faults,
                &report.human_steps,
                &lang,
            ),
            found.screen_with_detail(&report.faults, &lang)
        )
    });
    let rendered =
        crate::app_entry::platform_check::render_with_packages(summary, screen, &desktop);
    writeln!(out, "{rendered}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(if report.ok() && pointer.is_none() {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

#[cfg(target_os = "linux")]
fn runner_program_check(data_dir: &Path) -> Option<serde_json::Value> {
    use wefton_state_ports::store::{Bounded, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store};
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir).ok()?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: data_dir.to_owned(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        },
    );
    let projects = match store.list_bounded("projects", &|_| true, 16, 512).ok()? {
        Bounded::Complete(rows) => rows.into_iter().map(|row| row.id).collect::<Vec<_>>(),
        Bounded::Exceeded { .. } => return Some(serde_json::json!({"rows":[],"truncated":true})),
    };
    crate::app_entry::n01_status::runner_programs(data_dir, &projects)
}

/// The doctor cleaning command (`doctor --clean`, or the word `clean`):
/// stop and revert the run slices a crash left, and say what went.
fn clean_pool_slices(out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    let sweep = wefton_isolation_backends::bwrap_launch::sweep_orphaned_pool_slices();
    let summary = serde_json::json!({
        "scanned": sweep.scanned,
        "removed": sweep.removed,
        "message": format!(
            "{} run slices scanned, {} crash leftovers removed",
            sweep.scanned, sweep.removed
        ),
        "message_zh_tw": format!(
            "掃描 {} 個執行切片，移除 {} 個當機殘留",
            sweep.scanned, sweep.removed
        ),
    });
    writeln!(out, "{summary}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(ExitCode::Success)
}

/// One-line runner supervision and lingering report (read-only).
#[cfg(target_os = "linux")]
fn runner_supervision_json() -> serde_json::Value {
    use wefton_process::runner_unit::{LingerStatus, check_linger, missing_user_manager};
    if let Some(missing) = missing_user_manager() {
        return serde_json::json!({
            "userManager": false,
            "missing": missing,
            "message": format!("systemd user manager unavailable ({missing}); runners run without crash restart or login resume."),
            "message_zh_tw": format!("systemd 使用者管理員無法使用（{missing}）；執行器將在無崩潰重啟與登入恢復的模式下執行。"),
        });
    }
    match check_linger() {
        LingerStatus::Enabled => serde_json::json!({
            "userManager": true,
            "linger": true,
            "message": "Work continues before you sign in (systemd lingering is on).",
            "message_zh_tw": "登入前工作也會繼續執行（systemd lingering 已開啟）。",
        }),
        LingerStatus::Disabled { user } => {
            let cmd = format!("loginctl enable-linger {user}");
            serde_json::json!({
                "userManager": true,
                "linger": false,
                "command": cmd,
                "message": format!("Work starts only after you sign in (systemd lingering is off); to run before sign-in: {cmd}"),
                "message_zh_tw": format!("工作只會在你登入後啟動（systemd lingering 未開啟）；若要在登入前執行：{cmd}"),
            })
        }
        LingerStatus::Unknown { user } => {
            let cmd = format!("loginctl enable-linger {user}");
            serde_json::json!({
                "userManager": true,
                "linger": serde_json::Value::Null,
                "command": cmd,
                "message": format!("Could not check whether work continues before sign-in (systemd lingering unknown); to run before sign-in: {cmd}"),
                "message_zh_tw": format!("無法確認登入前工作是否會繼續執行（systemd lingering 狀態不明）；若要在登入前執行：{cmd}"),
            })
        }
    }
}

/// What the sweep of retired seats' copies remembers, per project: copies
/// that went with their size and the commands that bring kept work back,
/// copies that stay and why, and copies whose work could not be saved and
/// why. Absent when no pass remembered anything, and never a failure: a
/// store that cannot be read reads as no copies.
/// One row per vendor with recorded usage reads: readable or not, since
/// when, and why. Only what was recorded; doctor never launches a reader.
fn usage_reads_report(data_dir: &Path) -> Option<serde_json::Value> {
    use std::collections::BTreeMap;
    let state = crate::web_fetch::open_state_ports(data_dir).ok()?;
    let projects = match state.store().list_bounded("projects", &|_| true, 64, 1024) {
        Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
        _ => return None,
    };
    // The newest observed state per vendor wins, over at most 64 projects.
    let mut merged: BTreeMap<String, wefton_usage::read_state::BindingReadability> =
        BTreeMap::new();
    for project in projects.iter().take(64) {
        let Ok(rows) = wefton_usage::read_state::binding_readabilities(&state, &project.id) else {
            continue;
        };
        for row in rows {
            match merged.get(&row.runtime) {
                Some(known) if known.observed_at >= row.observed_at => {}
                _ => {
                    merged.insert(row.runtime.clone(), row);
                }
            }
        }
    }
    if merged.is_empty() {
        return None;
    }
    let rows: Vec<serde_json::Value> = merged
        .values()
        .map(|row| {
            let since = row
                .since
                .map(wefton_usage_rules::present::quota_utc_timestamp);
            let (message, message_zh_tw) = usage_read_message(
                &row.runtime,
                row.readable,
                row.unlimited,
                row.cause.as_deref(),
                since.as_deref(),
            );
            serde_json::json!({
                "runtime": row.runtime,
                "readable": row.readable,
                "unlimited": row.unlimited,
                "notReadableSince": since,
                "cause": row.cause,
                "message": message,
                "message_zh_tw": message_zh_tw,
            })
        })
        .collect();
    Some(serde_json::Value::Array(rows))
}

/// One vendor's usage-read sentence for doctor: an unlimited account
/// says "no limit", never unreadable.
fn usage_read_message(
    runtime: &str,
    readable: bool,
    unlimited: bool,
    cause: Option<&str>,
    since: Option<&str>,
) -> (String, String) {
    if unlimited && readable {
        return ("no limit".to_string(), "沒有限制".to_string());
    }
    match (readable, cause) {
        (false, Some(code)) => {
            let (en, zh) = wefton_usage_rules::answers::failure_text(runtime, code);
            let at = since.unwrap_or("unknown");
            (
                format!("not readable since {at} ({en})"),
                format!("自 {at} 起讀不到（{zh}）"),
            )
        }
        (false, None) => ("not readable".to_string(), "讀不到".to_string()),
        (true, _) => ("usage is readable".to_string(), "用量可讀".to_string()),
    }
}

fn copies_report(data_dir: &Path) -> Option<serde_json::Value> {
    if !data_dir.join("sandbox.json").is_file() {
        return None;
    }
    let state = crate::web_fetch::open_state_ports(data_dir).ok()?;
    let rows = match state
        .store()
        .list_bounded("copy-sweep", &|_| true, 64, 1024)
    {
        Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
        _ => return None,
    };
    decode_copies(&rows)
}

/// Restore commands shown per removed copy at most; the audit line keeps all.
const COPIES_RESTORE_MOST: usize = 32;

/// Why a copy stays, in both languages; unknown codes read as themselves.
fn kept_reason_text(reason: &str) -> (String, String) {
    let known: Option<(&str, &str)> = match reason {
        "agent-active" => Some(("A seat still works in the copy.", "仍有席位使用此副本。")),
        "within-retention" => Some((
            "The copy is still within its retention period.",
            "副本仍在保留期內。",
        )),
        "git-unavailable" => Some((
            "Git could not be asked about the copy.",
            "無法透過 Git 查詢此副本。",
        )),
        "uncommitted-changes" => Some((
            "The copy holds uncommitted changes.",
            "副本中有未提交的變更。",
        )),
        "unmerged-or-unpushed" => Some((
            "The copy holds commits that are not merged or pushed.",
            "副本中有尚未合併或推送的提交。",
        )),
        "state-unknown" => Some((
            "The copy's state could not be read.",
            "無法讀取副本的狀態。",
        )),
        "open-task" => Some(("The seat still has an open task.", "席位仍有未完成的任務。")),
        "in-use" => Some(("A process works in the copy.", "有處理程序正在使用此副本。")),
        "ignored-files" => Some((
            "The copy holds ignored files that are no build output.",
            "副本中有非建構產物的忽略檔案。",
        )),
        "nested-repository" => Some((
            "The copy holds a submodule or another repository.",
            "副本中有子模組或其他儲存庫。",
        )),
        "first-pass" => Some((
            "The first pass only recorded the copy.",
            "第一次掃描僅記錄此副本。",
        )),
        "kept-by-person" => Some((
            "A person keeps the copy with .wefton-keep.",
            "有人以 .wefton-keep 保留此副本。",
        )),
        "seat-unknown" => Some((
            "No seat owns the copy; it is never removed by itself.",
            "沒有席位擁有此副本；它永遠不會被自動移除。",
        )),
        "deferred" => Some((
            "This pass reached its limit; the next pass goes on.",
            "本次已達上限；下次會繼續。",
        )),
        _ => None,
    };
    match known {
        Some((en, zh)) => (en.to_string(), zh.to_string()),
        None => (reason.to_string(), reason.to_string()),
    }
}

/// Why a copy's work could not be saved, in both languages.
fn failed_reason_text(reason: &str) -> (String, String) {
    let known: Option<(&str, &str)> = match reason {
        "copy_not_kept" => Some((
            "The copy's work could not be saved in the project's repository.",
            "無法把副本的內容保存到專案儲存庫。",
        )),
        "copy_too_many_refs" => Some((
            "The copy holds more refs than one pass saves.",
            "副本的參照太多，一次無法全部保存。",
        )),
        "git_failed" => Some((
            "A git command failed while saving the copy.",
            "保存副本時 Git 指令失敗。",
        )),
        "not_found" => Some(("The project's repository is missing.", "專案儲存庫遺失。")),
        "spawn_uncertain" => Some((
            "A command may or may not have started; nothing was removed.",
            "指令可能已啟動也可能沒有；未移除任何項目。",
        )),
        "copy_record_unavailable" => Some((
            "The sweep record could not be written.",
            "無法寫入清理紀錄。",
        )),
        "copy_not_removed" => Some((
            "The copy's work was saved, but the folder could not be removed.",
            "副本的內容已保存，但資料夾無法移除。",
        )),
        _ => None,
    };
    match known {
        Some((en, zh)) => (en.to_string(), zh.to_string()),
        None => (reason.to_string(), reason.to_string()),
    }
}

fn decode_copies(rows: &[wefton_state_ports::store::StoredRecord]) -> Option<serde_json::Value> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let text = |entry: &JsonValue, key: &str| match entry {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let bytes = |entry: &JsonValue| match entry {
        JsonValue::Object(fields) => match fields.get("bytes") {
            Some(JsonValue::Number(JsonNumber::Unsigned(bytes))) => *bytes,
            _ => 0,
        },
        _ => 0,
    };
    let list =
        |fields: &std::collections::BTreeMap<String, JsonValue>, key: &str| match fields.get(key) {
            Some(JsonValue::Array(entries)) => entries.clone(),
            _ => Vec::new(),
        };
    let mut projects = Vec::new();
    let (mut kept_count, mut removed_count, mut failed_count) = (0_u64, 0_u64, 0_u64);
    for row in rows {
        let removed: Vec<serde_json::Value> = list(&row.fields, "removed")
            .iter()
            .map(|entry| {
                let restore = match entry {
                    JsonValue::Object(fields) => match fields.get("restore") {
                        Some(JsonValue::Array(commands)) => commands
                            .iter()
                            .filter_map(|command| match command {
                                JsonValue::String(command) => Some(command.clone()),
                                _ => None,
                            })
                            .collect::<Vec<_>>(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                let truncated = restore.len() > COPIES_RESTORE_MOST;
                let mut shown = restore;
                shown.truncate(COPIES_RESTORE_MOST);
                serde_json::json!({
                    "path": text(entry, "path"),
                    "bytes": bytes(entry),
                    "restore": shown,
                    "restoreTruncated": truncated,
                })
            })
            .collect();
        let kept: Vec<serde_json::Value> = list(&row.fields, "kept")
            .iter()
            .map(|entry| {
                let reason = text(entry, "reason");
                let (en, zh) = kept_reason_text(&reason);
                serde_json::json!({
                    "path": text(entry, "path"),
                    "bytes": bytes(entry),
                    "reason": reason,
                    "message": en,
                    "message_zh_tw": zh,
                    "detail": text(entry, "detail"),
                })
            })
            .collect();
        let failed: Vec<serde_json::Value> = list(&row.fields, "failed")
            .iter()
            .map(|entry| {
                let reason = text(entry, "reason");
                let (en, zh) = failed_reason_text(&reason);
                serde_json::json!({
                    "path": text(entry, "path"),
                    "reason": reason,
                    "message": en,
                    "message_zh_tw": zh,
                })
            })
            .collect();
        if removed.is_empty() && kept.is_empty() && failed.is_empty() {
            continue;
        }
        let count =
            |entries: &[serde_json::Value]| u64::try_from(entries.len()).unwrap_or(u64::MAX);
        removed_count = removed_count.saturating_add(count(&removed));
        kept_count = kept_count.saturating_add(count(&kept));
        failed_count = failed_count.saturating_add(count(&failed));
        projects.push(serde_json::json!({
            "project": row.id,
            "removed": removed,
            "kept": kept,
            "failed": failed,
        }));
    }
    if projects.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "message": format!(
            "{kept_count} copies kept, {removed_count} removed, {failed_count} unsavable."
        ),
        "message_zh_tw": format!(
            "{kept_count} 個副本保留，{removed_count} 個已移除，{failed_count} 個無法保存。"
        ),
        "projects": projects,
    }))
}

/// One-line warning (EN / zh-TW) emitted by `wefton doctor` only on kernels
/// without Landlock abstract-socket scoping (Linux before 6.12); `None` on
/// newer kernels.
#[cfg(any(target_os = "linux", test))]
fn abstract_socket_warning(scoped: bool) -> Option<serde_json::Value> {
    if scoped {
        return None;
    }
    Some(serde_json::json!({
        "abstractSocketScope": false,
        "message": "This kernel lacks Landlock abstract-socket scoping (before Linux 6.12, e.g. 6.6/6.8): shared-network sandboxes (Full-network turns, Full-network browsers, networked tool servers, usage queries, tier-2 runs, reviewed runtime probes, networked login probes) can reach host abstract Unix sockets (X server, desktop services); set project network to none or use Linux 6.12+.",
        "message_zh_tw": "此核心缺少 Landlock 抽象 socket 隔離（低於 Linux 6.12，例如 6.6/6.8）：共用網路的沙盒（完整網路的回合、完整網路瀏覽器、連網工具伺服器、用量查詢、tier-2 執行、已審查執行環境探測、連網登入探測）可連上主機的抽象 Unix socket（X 伺服器、桌面服務）；請將專案網路設為 none 或改用 Linux 6.12 以上核心。",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_checks_names_every_fault_and_step_or_passes() {
        use crate::app_entry::platform_check::faults::Item;
        use crate::app_entry::platform_check::faults::human_checks;
        use wefton_cli::cli_output::Language;
        let lang = Language::En;
        assert_eq!(human_checks(&[], &[], &lang), "Host checks passed.");
        let text = human_checks(
            &[Item::new("bwrap_missing", "bwrap=/usr/bin/bwrap")],
            &[Item::new("wsl_memory_low", "4096 MiB total")],
            &lang,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].contains("2 problems"), "{text}");
        assert!(
            lines[1].contains("bubblewrap") && lines[1].contains("bwrap=/usr/bin/bwrap"),
            "{text}"
        );
        assert!(lines[2].contains("4096 MiB total"), "{text}");
    }

    #[test]
    fn human_checks_says_one_problem_and_never_doubles_signs() {
        use crate::app_entry::platform_check::faults::Item;
        use crate::app_entry::platform_check::faults::human_checks;
        use wefton_cli::cli_output::Language;
        let lang = Language::En;
        let one = human_checks(
            &[Item::new("bwrap_missing", "bwrap=/usr/bin/bwrap")],
            &[],
            &lang,
        );
        assert!(one.starts_with("Host checks: 1 problem.\n"), "{one}");
        assert!(!one.contains("1 problems"), "{one}");
        // The walk's line: the cause ends a sentence, the detail follows.
        let doubled = human_checks(
            &[],
            &[Item::new("vendor_sign_in", "no runtime login found")],
            &lang,
        );
        assert!(
            doubled.contains("for the runtime: no runtime login found"),
            "{doubled}"
        );
        assert!(
            !doubled.contains(".:") && !doubled.contains("。："),
            "{doubled}"
        );
    }

    #[test]
    fn r2_unlimited_account_says_no_limit_in_doctor() {
        let (en, zh) = usage_read_message("github.copilot", true, true, None, None);
        assert_eq!((en.as_str(), zh.as_str()), ("no limit", "沒有限制"));
        let (en, _) = usage_read_message(
            "github.copilot",
            false,
            true,
            Some("usage_source_timed_out"),
            Some("2026-12-28T00:00:00Z"),
        );
        assert!(en.contains("not readable since"), "{en}");
        let (en, _) = usage_read_message("xai.grok", true, false, None, None);
        assert_eq!(en, "usage is readable");
    }

    #[test]
    fn abstract_socket_warning_only_on_unscoped_kernels() {
        assert!(abstract_socket_warning(true).is_none());
        let warning = abstract_socket_warning(false).expect("warning on unscoped kernel");
        assert_eq!(warning["abstractSocketScope"], serde_json::json!(false));
        let en = warning["message"].as_str().unwrap();
        let zh = warning["message_zh_tw"].as_str().unwrap();
        assert!(!en.contains('\n'), "EN warning must be one line: {en}");
        assert!(!zh.contains('\n'), "zh-TW warning must be one line: {zh}");
        for part in [
            "6.12",
            "turns",
            "browsers",
            "tool servers",
            "usage queries",
            "tier-2",
            "reviewed runtime probes",
            "login probes",
            "abstract Unix sockets",
            "none",
        ] {
            assert!(en.contains(part), "EN warning missing {part:?}: {en}");
        }
        for part in [
            "6.12",
            "回合",
            "瀏覽器",
            "工具伺服器",
            "用量查詢",
            "tier-2",
            "已審查執行環境探測",
            "登入探測",
            "抽象 Unix socket",
            "none",
        ] {
            assert!(zh.contains(part), "zh-TW warning missing {part:?}: {zh}");
        }
    }

    fn sweep_json(value: serde_json::Value) -> super::JsonValue {
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        match value {
            serde_json::Value::String(text) => JsonValue::String(text),
            serde_json::Value::Number(number) => JsonValue::Number(
                number
                    .as_u64()
                    .map(JsonNumber::Unsigned)
                    .unwrap_or(JsonNumber::Unsigned(0)),
            ),
            serde_json::Value::Array(items) => {
                JsonValue::Array(items.into_iter().map(sweep_json).collect())
            }
            serde_json::Value::Object(map) => JsonValue::Object(
                map.into_iter()
                    .map(|(key, value)| (key, sweep_json(value)))
                    .collect(),
            ),
            _ => JsonValue::Null,
        }
    }

    fn sweep_row(
        removed: Vec<serde_json::Value>,
        kept: Vec<serde_json::Value>,
        failed: Vec<serde_json::Value>,
    ) -> wefton_state_ports::store::StoredRecord {
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::StoredRecord;
        StoredRecord {
            id: "p".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([
                (
                    "removed".into(),
                    JsonValue::Array(removed.into_iter().map(sweep_json).collect()),
                ),
                (
                    "kept".into(),
                    JsonValue::Array(kept.into_iter().map(sweep_json).collect()),
                ),
                (
                    "failed".into(),
                    JsonValue::Array(failed.into_iter().map(sweep_json).collect()),
                ),
            ]),
        }
    }

    #[test]
    fn copies_decode_removed_kept_and_failed() {
        let rows = [sweep_row(
            vec![serde_json::json!({
                "path": "/data/worktrees/p/eng",
                "bytes": 42,
                "restore": ["git -C '/repo' branch wefton-restored/eng/0 refs/wefton/kept/1/eng/abc"],
            })],
            vec![serde_json::json!({
                "path": "/data/worktrees/p/meng",
                "bytes": 7,
                "reason": "ignored-files",
                "detail": "secret.env (16 bytes)",
            })],
            vec![serde_json::json!({
                "path": "/data/worktrees/p/stuck",
                "reason": "copy_not_kept",
            })],
        )];
        let copies = decode_copies(&rows).expect("copies decode");
        assert_eq!(
            copies["message"], "1 copies kept, 1 removed, 1 unsavable.",
            "{copies}"
        );
        assert!(
            copies["message_zh_tw"]
                .as_str()
                .unwrap()
                .contains("1 個副本保留"),
            "{copies}"
        );
        let project = &copies["projects"][0];
        assert_eq!(project["project"], "p");
        assert_eq!(project["removed"][0]["bytes"], 42);
        assert!(
            project["removed"][0]["restore"][0]
                .as_str()
                .unwrap()
                .contains("wefton-restored/eng/0"),
            "{copies}"
        );
        assert_eq!(project["kept"][0]["reason"], "ignored-files");
        assert_eq!(project["kept"][0]["detail"], "secret.env (16 bytes)");
        assert!(
            project["kept"][0]["message"]
                .as_str()
                .unwrap()
                .contains("ignored files"),
            "{copies}"
        );
        assert!(
            project["kept"][0]["message_zh_tw"]
                .as_str()
                .unwrap()
                .contains("忽略檔案"),
            "{copies}"
        );
        assert_eq!(project["failed"][0]["reason"], "copy_not_kept");
        assert!(
            project["failed"][0]["message"]
                .as_str()
                .unwrap()
                .contains("could not be saved"),
            "{copies}"
        );
    }

    #[test]
    fn copies_absent_when_nothing_remembered() {
        assert!(decode_copies(&[]).is_none(), "no rows, no section");
        let rows = [sweep_row(Vec::new(), Vec::new(), Vec::new())];
        assert!(decode_copies(&rows).is_none(), "empty rows, no section");
        let (en, zh) = kept_reason_text("from-tomorrow");
        assert_eq!(
            (en.as_str(), zh.as_str()),
            ("from-tomorrow", "from-tomorrow")
        );
        let (en, zh) = failed_reason_text("from-tomorrow");
        assert_eq!(
            (en.as_str(), zh.as_str()),
            ("from-tomorrow", "from-tomorrow")
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod skipped_cache_tests {
    use super::*;

    /// The copies are read-only: the product's own remover takes them away,
    /// also when the test fails.
    struct Copies(std::path::PathBuf);

    impl Drop for Copies {
        fn drop(&mut self) {
            wefton_isolation_backends::home_view::remove_copy_tree(&self.0);
        }
    }

    /// What a copy leaves out of its caches is told once, in the
    /// home-tools report, beside the row that stays usable.
    #[test]
    fn doctor_names_the_skipped_caches_of_a_brought_row() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let _copies = Copies(root.join("home/data"));
        let home = root.join("home");
        let data = home.join("data");
        std::fs::create_dir_all(home.join("project")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        let python = home.join(".pyenv/versions/3.12.0/bin/python");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "#!/bin/sh\necho tool\n").unwrap();
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        let big = home.join(".cache/pip/wheels/big.whl");
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        std::fs::File::create(&big)
            .unwrap()
            .set_len(512 * 1024 * 1024 + 1)
            .unwrap();
        let report = home_tools_report_at(&data, &home, &home.join("project"));
        let rows = report.get("rows").and_then(|rows| rows.as_array()).unwrap();
        let pyenv = rows
            .iter()
            .find(|row| row.get("id").and_then(|id| id.as_str()) == Some("pyenv"))
            .expect("the installed row is spoken of");
        assert_eq!(
            pyenv.get("reason").and_then(|reason| reason.as_str()),
            Some("brought_in"),
            "the tools come in: {report}"
        );
        let skipped = pyenv
            .get("skippedCaches")
            .and_then(|skipped| skipped.as_array())
            .expect("skipped caches are told");
        assert!(
            skipped
                .iter()
                .filter_map(|cache| cache.as_str())
                .any(|cache| cache.contains("pip")),
            "what is left out is told once: {report}"
        );
    }

    #[test]
    fn browser_report_marks_the_embedded_engine_ready() {
        let ready = browser_report(true);
        assert_eq!(ready["ready"], serde_json::json!(true));
        assert_eq!(
            ready["engine"],
            serde_json::json!(crate::browser_embedded::ENGINE_NAME)
        );
        let missing = browser_report(false);
        assert_eq!(missing["ready"], serde_json::json!(false));
        assert_eq!(missing["reason"], serde_json::json!("browser_not_built_in"));
        assert!(
            missing["message"]
                .as_str()
                .unwrap_or_default()
                .contains("published wefton"),
            "{missing}"
        );
    }

    #[test]
    fn desktop_line_is_ready_or_names_the_missing_package() {
        let ready = desktop_line_with(&[]);
        assert_eq!(ready["state"], serde_json::json!("ready"));
        let missing = desktop_line_with(&["at-spi2-core"]);
        assert_eq!(missing["state"], serde_json::json!("missing"));
        assert_eq!(
            missing["missingPackages"],
            serde_json::json!(["at-spi2-core"])
        );
        for key in ["message", "message_zh_tw"] {
            let text = missing[key].as_str().unwrap_or_default();
            assert!(text.contains("at-spi2-core"), "{key}: {text}");
            assert!(!text.contains("--variant"), "{key}: {text}");
        }
    }
}
