use std::path::Path;
use wefton_feature_ports::{plugins::PluginService, projects::ProjectService};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::StatePorts;
use wefton_usage::api_route::{self, Limit, Route};

#[cfg(target_os = "linux")]
fn runner_binary_difference(
    running: &std::fs::File,
    disk: &std::fs::File,
    disk_path: &Path,
) -> Option<bool> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::{FileExt, MetadataExt};
    const MAX_BINARY: u64 = 512 * 1024 * 1024;
    fn digest(file: &std::fs::File, len: u64) -> Option<[u8; 32]> {
        let mut hash = Sha256::new();
        let mut buf = [0u8; 65536];
        let mut offset = 0;
        while offset < len {
            let want = usize::try_from((len - offset).min(buf.len() as u64)).ok()?;
            let count = file.read_at(&mut buf[..want], offset).ok()?;
            if count == 0 {
                return None;
            }
            hash.update(&buf[..count]);
            offset += count as u64;
        }
        Some(hash.finalize().into())
    }
    let a = running.metadata().ok()?;
    let b = disk.metadata().ok()?;
    if !a.is_file() || !b.is_file() || a.len() > MAX_BINARY || b.len() > MAX_BINARY {
        return None;
    }
    let different = if a.dev() == b.dev() && a.ino() == b.ino() {
        false
    } else if a.len() != b.len() {
        true
    } else {
        digest(running, a.len())? != digest(disk, b.len())?
    };
    let after_a = running.metadata().ok()?;
    let after_b = disk.metadata().ok()?;
    let current = std::fs::File::open(disk_path).ok()?.metadata().ok()?;
    let unchanged = |before: &std::fs::Metadata, after: &std::fs::Metadata| {
        before.dev() == after.dev()
            && before.ino() == after.ino()
            && before.len() == after.len()
            && before.mtime() == after.mtime()
            && before.mtime_nsec() == after.mtime_nsec()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec()
    };
    (unchanged(&a, &after_a) && unchanged(&b, &after_b) && unchanged(&b, &current))
        .then_some(different)
}

/// Compare the files actually held open by a live systemd runner and this
/// command's on-disk program. Unknown is reported rather than guessed.
#[cfg(target_os = "linux")]
pub(crate) fn runner_programs(data_dir: &Path, projects: &[String]) -> Option<serde_json::Value> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::Pid;
    use std::sync::Arc;

    const MAX_PROJECTS: usize = 16;
    let disk = std::env::current_exe().ok().and_then(|path| {
        std::fs::File::open(&path)
            .ok()
            .map(|file| Arc::new((path, file)))
    });
    let rows = std::thread::scope(|scope| {
        let tasks: Vec<_> = projects.iter().take(MAX_PROJECTS).map(|project| {
            let disk = disk.clone();
            scope.spawn(move || {
                let unit = wefton_process::runner_unit::query_runner_unit(data_dir, project)?;
                if unit.active_state != "active" || unit.main_pid <= 1 {
                    return None;
                }
                let check = || -> Option<bool> {
                    let pid = Pid::from_raw(i32::try_from(unit.main_pid).ok()?)?;
                    let pidfd = wefton_process::proc_ref::open_poll_pidfd(pid)?;
                    let running = std::fs::File::open(format!("/proc/{}/exe", unit.main_pid)).ok()?;
                    let (disk_path, disk) = disk.as_deref()?;
                    let different = runner_binary_difference(&running, disk, disk_path)?;
                    let again = wefton_process::runner_unit::query_runner_unit(data_dir, project)?;
                    if again.active_state != "active" || again.main_pid != unit.main_pid {
                        return None;
                    }
                    let timeout = Timespec { tv_sec: 0, tv_nsec: 0 };
                    if poll(&mut [PollFd::new(&pidfd, PollFlags::IN)], Some(&timeout)).ok()? != 0 {
                        return None;
                    }
                    Some(different)
                };
                let (en, zh) = match check() {
                    Some(false) => return None,
                    Some(true) => (
                        "A running runner uses a different executable from the program on disk; it may be older. Wait for all turns to finish, then restart the runner.",
                        "執行中的執行器使用的程式與磁碟上的不同，可能是舊版。請等所有回合結束後重新啟動執行器。",
                    ),
                    None => (
                        "Could not compare the running runner with the program on disk.",
                        "無法比較執行中的執行器與磁碟上的程式。",
                    ),
                };
                Some(serde_json::json!({"project":project,"message":en,"message_zh_tw":zh}))
            })
        }).collect();
        tasks
            .into_iter()
            .filter_map(|task| task.join().ok().flatten())
            .collect::<Vec<_>>()
    });
    (projects.len() > MAX_PROJECTS || !rows.is_empty())
        .then(|| serde_json::json!({"rows":rows,"truncated":projects.len() > MAX_PROJECTS}))
}

#[cfg(target_os = "linux")]
pub(crate) fn inject_runner_programs(report: &str, data_dir: &Path, projects: &[String]) -> String {
    let Some(notice) = runner_programs(data_dir, projects) else {
        return report.to_owned();
    };
    let Ok(mut json) = serde_json::from_str::<serde_json::Value>(report) else {
        return report.to_owned();
    };
    let Some(object) = json.as_object_mut() else {
        return report.to_owned();
    };
    object.insert("runnerPrograms".into(), notice);
    json.to_string()
}

pub fn status(
    data_dir: &Path,
    projects: &dyn ProjectService,
    plugins: &dyn PluginService,
) -> Result<String, WeftonError> {
    status_with_quota(
        data_dir,
        projects,
        plugins,
        "unknown",
        &super::host_resource_provider::provider(data_dir.to_path_buf()),
    )
}

pub fn status_with_quota(
    data_dir: &Path,
    projects: &dyn ProjectService,
    plugins: &dyn PluginService,
    quota: &str,
    resources: &std::sync::Arc<dyn Fn() -> String + Send + Sync>,
) -> Result<String, WeftonError> {
    status_with_quota_and_sessions_root(data_dir, projects, plugins, quota, resources, None)
}

fn desktop_status(
    desktop: wefton_isolation_backends::desktop_launch::SessionDisplay,
    mut availability: serde_json::Value,
) -> serde_json::Value {
    // A package decision describes the machine at launch. Installing the
    // packages fixes readiness immediately, but cannot add mounts to a
    // live sandbox. Keep role and isolation refusals distinct.
    let package_record = desktop.reason == "desktop_packages_missing";
    availability["display"] =
        if (!desktop.session_alive || package_record) && availability["state"].is_string() {
            availability["state"].clone()
        } else {
            wefton_isolation_backends::desktop_launch::decision_name(desktop.decision).into()
        };
    availability["reason"] = if package_record && availability["state"] == "ready" {
        if desktop.session_alive {
            "desktop_restart_session".into()
        } else {
            "desktop_packages_present".into()
        }
    } else {
        desktop.reason.into()
    };
    availability["session_alive"] = desktop.session_alive.into();
    availability
}

/// [`status_with_quota`] against an explicit sessions root: `None` reads
/// the host's real root, `Some` a scratch root for tests. Desktop readiness
/// comes from the same system probe as doctor. Only a live session has
/// a launch decision that can override readiness for this display.
pub fn status_with_quota_and_sessions_root(
    data_dir: &Path,
    projects: &dyn ProjectService,
    plugins: &dyn PluginService,
    quota: &str,
    resources: &std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    sessions_root: Option<&Path>,
) -> Result<String, WeftonError> {
    let raw = wefton_cli::cli_version_status::status_with_retention(
        data_dir,
        projects,
        plugins,
        &wefton_policy_rules::policy_limits::retention_limits_of,
        Some(super::status_storage::storage(data_dir)),
    )?;
    let mut json: serde_json::Value = serde_json::from_str(&raw).map_err(|_| WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: "invalid status JSON".into(),
        details: Default::default(),
    })?;
    add_home_openings(&mut json, data_dir);
    json["resources"] = resources().into();
    json["quota"] = quota.into();
    // Only the host record can establish a live session.
    let desktop = match sessions_root {
        Some(root) => {
            wefton_isolation_backends::desktop_launch::read_session_display_in(root, data_dir)
        }
        None => wefton_isolation_backends::desktop_launch::read_session_display(data_dir),
    };
    #[cfg(target_os = "linux")]
    let availability =
        wefton_desktop::packages::readiness(&wefton_desktop::packages::missing_packages());
    #[cfg(not(target_os = "linux"))]
    let availability = serde_json::json!({});
    json["desktop"] = desktop_status(desktop, availability);
    json["mods"] = mods_status(projects);
    let billed = billed_by_api_key(data_dir);
    if !billed.is_empty() {
        json["apiKeyBilling"] = billed.into();
    }
    if let Some(routes) = api_routes_status(data_dir) {
        json["apiRoutes"] = routes;
    }
    let seats = vendor_seat_agents(data_dir);
    if !seats.is_empty() {
        json["seats"] = seats.into();
    }
    json["codeIndex"] = code_index_status(data_dir, projects);
    json["projectNetworks"] = project_networks(data_dir);
    Ok(json.to_string())
}

// gitrepo-reviewed: code_index_status
fn code_index_status(data_dir: &Path, projects: &dyn ProjectService) -> serde_json::Value {
    let Ok(list) = projects.projects() else {
        return serde_json::Value::Null;
    };
    let mut lines = Vec::new();
    for project in list {
        let current = project.repo.as_ref().and_then(|repo| {
            let verified = projects.verified_git_folder(&project.id);
            let whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                verified,
                Path::new(repo),
            );
            wefton_code_index::git_objects::resolve_commit(Path::new(repo), "HEAD", &whose).ok()
        });
        if let Some(line) =
            wefton_code_index::notice::index_notice(data_dir, &project.id, current.as_deref())
        {
            lines.push(serde_json::json!({"project": project.id, "line": line}));
        }
    }
    serde_json::Value::Array(lines)
}

/// The `status --human` line for a failed or old code index; empty when none.
pub fn human_code_index(value: &serde_json::Value) -> String {
    let Some(rows) = value.get("codeIndex").and_then(|v| v.as_array()) else {
        return String::new();
    };
    rows.iter()
        .filter_map(|row| {
            let line = row.get("line").and_then(|v| v.as_str())?;
            Some(format!("\n{line}"))
        })
        .collect()
}

/// Whether a vendor's own sign-in file holds an API key, so that the vendor
/// bills every use. Only the kind of sign-in is taken from the file.
fn signed_in_with_api_key(runtime: &str, file: &Path) -> bool {
    use std::io::Read;
    let mut text = String::new();
    let read =
        std::fs::File::open(file).and_then(|file| file.take(64 * 1024).read_to_string(&mut text));
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let held = |entry: &serde_json::Value| entry.as_str().is_some_and(|text| !text.is_empty());
    read.is_ok()
        && match runtime {
            "openai.codex" => match value["auth_mode"].as_str() {
                Some(mode) => mode == "apikey",
                None => held(&value["OPENAI_API_KEY"]) && value["tokens"].is_null(),
            },
            _ => {
                let meta = &value["providers"]["meta"];
                held(&meta["api_key"])
                    && meta["access_token"].is_null()
                    && meta["refresh_token"].is_null()
            }
        }
}

/// The sign-in file status reads for `runtime`: wefton's own file under
/// `<data_dir>/logins/<runtime>/` for billing checks.
pub(crate) fn billed_sign_in_file_in(runtime: &str, data_dir: &Path) -> Option<std::path::PathBuf> {
    if !matches!(runtime, "openai.codex" | "meta.muse") {
        return None;
    }
    wefton_execution_ports::person_login::wefton_login_primary_file(runtime, data_dir)
}

/// One entry for each runtime whose stored sign-in is wefton's API key.
fn billed_by_api_key(data_dir: &Path) -> Vec<serde_json::Value> {
    billed_by_api_key_in(data_dir)
}

/// [`billed_by_api_key`] for an explicit data folder.
fn billed_by_api_key_in(data_dir: &Path) -> Vec<serde_json::Value> {
    ["openai.codex", "meta.muse"]
    .into_iter()
    .filter(|runtime| {
        billed_sign_in_file_in(runtime, data_dir)
            .is_some_and(|file| signed_in_with_api_key(runtime, &file))
    })
    .map(|runtime| {
        let message = wefton_cli::ui_text::pick(
            "signed in with your own API key: the vendor bills every use. wefton does not show the cost and has no money limit; only the number of turns can be limited (wefton project limits set).",
            "以您自己的 API 金鑰登入：每次使用由廠商計費。wefton 不顯示費用，也沒有金額上限；只能限制回合數（wefton project limits set）。",
        );
        serde_json::json!({"runtime": runtime, "message": message})
    })
    .collect()
}

/// The line `status --human` adds for [`billed_by_api_key`], empty when none.
pub fn human_api_key_billing(value: &serde_json::Value) -> String {
    let Some(billed) = value["apiKeyBilling"].as_array() else {
        return String::new();
    };
    billed
        .iter()
        .map(|entry| {
            format!(
                "\nBilled per use / 依用量計費: {} {}",
                entry["runtime"].as_str().unwrap_or("unknown"),
                entry["message"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

/// Whether an agent runs on the person's own API key: its runtime is an
/// own-key runtime.
pub(crate) fn runs_on_own_key(runtime: &str) -> bool {
    runtime == api_route::RUNTIME || runtime.starts_with("api.")
}

/// A store in the data folder; an error when that folder is gone, so nothing
/// here ever makes it anew.
pub(crate) fn open_store(
    data_dir: &Path,
    dir: std::path::PathBuf,
) -> Result<wefton_storage::st_store::FileStore, wefton_foundation::core_error::WeftonError> {
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    Ok(wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir,
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        },
    ))
}

/// Agents that run on the person's own API key: every agent that is not
/// retired and whose runtime takes its models from a route, over all projects.
/// Reads only. Shared by status, doctor and `api-route list`.
pub(crate) fn own_key_agents(data_dir: &Path) -> Vec<serde_json::Value> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    let plain = |id: &str| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let mut agents = Vec::new();
    let projects = open_store(data_dir, data_dir.to_path_buf())
        .and_then(|store| store.list("projects", &|row| plain(&row.id)))
        .unwrap_or_default();
    for project in projects {
        let Ok(store) = open_store(data_dir, data_dir.join("projects").join(&project.id)) else {
            continue;
        };
        for row in store.list("agents", &|_| true).unwrap_or_default() {
            let field = |name: &str| match row.fields.get(name) {
                Some(JsonValue::String(seen)) => Some(seen.clone()),
                _ => None,
            };
            let retired =
                field("status").is_some_and(|status| status.eq_ignore_ascii_case("retired"));
            let runtime = field("runtimePluginId").unwrap_or_default();
            if retired || !runs_on_own_key(&runtime) {
                continue;
            }
            agents.push(serde_json::json!({
                "project": project.id,
                "agent": field("name").unwrap_or_else(|| row.id.clone()),
                "runtime": runtime,
                "route": field("modelId").filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| wefton_contracts::choice::vendor_default_shown_in(None, false)),
            }));
        }
    }
    agents
}

/// The network of every open project, for `status` and `doctor` alike:
/// project id to `full`, `none` or `unknown` (a project whose stored
/// policy has no network). One function so the two cannot disagree.
/// Reads only. Bounded: past 256 projects the map says truncated.
pub(crate) fn project_networks(data_dir: &Path) -> serde_json::Value {
    use wefton_state_ports::store::{Bounded, StorePort};
    let mut networks = serde_json::Map::new();
    let mut truncated = false;
    if let Ok(store) = open_store(data_dir, data_dir.to_path_buf()) {
        match store.list_bounded("projects", &|_| true, 256, 1024 * 1024) {
            Ok(Bounded::Complete(projects)) => {
                for project in projects {
                    let mode = wefton_contracts::launch_answer::project_network(&project.fields)
                        .unwrap_or("unknown");
                    networks.insert(project.id.clone(), mode.into());
                }
            }
            _ => truncated = true,
        }
    }
    serde_json::json!({"projects": networks, "truncated": truncated})
}

fn seat_model_texts(pool: &wefton_contracts::model_ids::SeatPool, named: bool) -> (String, String) {
    if named && let Some(model) = pool.model() {
        return (model.into(), model.into());
    }
    (
        wefton_contracts::choice::vendor_default_shown_in(pool.model(), false),
        wefton_contracts::choice::vendor_default_shown_in(pool.model(), true),
    )
}

/// Seats on vendor runtimes: every agent that is not retired and whose
/// runtime is not an own-key route, over all projects. Reads only.
/// Status shows what each seat runs on: its stored choice, or the
/// vendor default the program reported (or did not report).
pub(crate) fn vendor_seat_agents(data_dir: &Path) -> Vec<serde_json::Value> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    let plain = |id: &str| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let mut agents = Vec::new();
    let projects = open_store(data_dir, data_dir.to_path_buf())
        .and_then(|store| store.list("projects", &|row| plain(&row.id)))
        .unwrap_or_default();
    for project in projects {
        let Ok(store) = open_store(data_dir, data_dir.join("projects").join(&project.id)) else {
            continue;
        };
        let _seat_reads = store.hold_read_connection();
        for row in store.list("agents", &|_| true).unwrap_or_default() {
            let field = |name: &str| match row.fields.get(name) {
                Some(JsonValue::String(seen)) => Some(seen.clone()),
                _ => None,
            };
            let retired =
                field("status").is_some_and(|status| status.eq_ignore_ascii_case("retired"));
            let runtime = field("runtimePluginId").unwrap_or_default();
            if retired
                || runs_on_own_key(&runtime)
                || !wefton_agents::agent_registry::has_seat_runtime(
                    &runtime,
                    field("role").is_some_and(|r| r.eq_ignore_ascii_case("leader")),
                )
            {
                continue;
            }
            use wefton_feature_ports::launch_judge::{SeatAccount, seat_pool_of};
            let pool = seat_pool_of(&store, &row, SeatAccount::LastUsed).unwrap_or_else(|_| {
                wefton_contracts::model_ids::SeatPool::new(&runtime, None, None, None)
            });
            let named = field("modelId").is_some_and(|model| !model.trim().is_empty());
            let (model, model_zh) = seat_model_texts(&pool, named);
            agents.push(serde_json::json!({
                "project": project.id,
                "agent": field("name").unwrap_or_else(|| row.id.clone()),
                "runtime": runtime,
                "model": model,
                "modelZh": model_zh,
                "account": pool.account(),
            }));
        }
    }
    agents
}

pub(crate) fn human_vendor_seats(value: &serde_json::Value) -> String {
    value["seats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|seat| {
            let project = seat["project"].as_str()?;
            let agent = seat["agent"].as_str()?;
            let runtime = seat["runtime"].as_str()?;
            let model = seat["model"].as_str()?;
            let zh = seat["modelZh"].as_str()?;
            let account = seat["account"]
                .as_str()
                .map_or_else(String::new, |label| format!("#{label}"));
            let description = if zh == model {
                model.to_owned()
            } else {
                format!("{model} / {zh}")
            };
            Some(format!(
                "\nSeat / 席位 {project}/{agent} ({runtime}{account}): {description}"
            ))
        })
        .collect()
}

fn now_unix() -> u64 {
    // The day is the one on this computer's clock.
    wefton_foundation::local_time::install(wefton_host_state::local_clock::utc_offset);
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Book the attempts whose process ended before it could: their whole
/// reservation counts, as an estimate.
pub(crate) fn settle_dead_attempts(
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<(), WeftonError> {
    let alive = |runner: &api_route::Runner| {
        wefton_process::owner_process::start_identity(runner.pid)
            .is_some_and(|now| runner.started.is_empty() || now == runner.started)
    };
    api_route::settle_dead(store, &alive, now_unix())
}

/// A limit for JSON: a number, or the word `off`.
pub(crate) fn limit_json(limit: Limit) -> serde_json::Value {
    limit.tokens().map_or("off".into(), Into::into)
}

/// One route as status, doctor and `api-route` show it: its entries, its
/// limits, what today used, what it waits for. The one place these numbers
/// are put together. Reads only.
pub(crate) fn route_json(
    store: &dyn wefton_state_ports::store::StorePort,
    route: &Route,
) -> Result<serde_json::Value, WeftonError> {
    use wefton_foundation::local_time::{local_text, next_local_day};
    let now = now_unix();
    let day = api_route::day_use(store, &route.name, now)?;
    let entries: Vec<serde_json::Value> = route
        .entries
        .iter()
        .enumerate()
        .map(|(index, (provider, model))| {
            serde_json::json!({
                "position": index + 1,
                "provider": provider,
                "model": model,
                "free": wefton_model_rules::gateway_oxllm::free_model(provider, model),
            })
        })
        .collect();
    let mut shown = serde_json::json!({
        "name": route.name,
        "api": route.api,
        "entries": entries,
        "turnLimit": limit_json(route.turn),
        "dayLimit": limit_json(route.day),
        "dayUsed": day.used,
        "dayEstimated": day.estimated,
        "dayCached": day.cached,
        "dayFree": day.free,
        "dayTurnsAt": local_text(next_local_day(now)),
        // Billionths of the provider's own unit, as it reported them.
        "costReported": day.cost.map(|cost| cost as f64 / 1e9),
    });
    match api_route::answer(store, &route.name, now)? {
        api_route::Answer::WaitDay { until, spent } => {
            shown["waitsUntil"] = local_text(until).into();
            shown["atLimit"] = spent.into();
        }
        api_route::Answer::Go { entry, skipped } => {
            shown["next"] = (entry + 1).into();
            if !skipped.is_empty() {
                shown["atLimit"] = skipped.into();
            }
        }
        api_route::Answer::NoRoute => {}
    }
    if let Some(notice) = api_route::notice_of(&route.name, day.used, route.day, now) {
        let (en, zh) = notice.text();
        shown["notice"] = serde_json::json!({
            "used": notice.used,
            "limit": notice.limit,
            "resetAt": local_text(notice.until),
            "raise": notice.raise,
            "text": en,
            "textZh": zh,
        });
    }
    if let Some((en, zh)) = api_route::no_cache_of(store, route)? {
        shown["reportsCachedInput"] = false.into();
        shown["cacheText"] = en.into();
        shown["cacheTextZh"] = zh.into();
    }
    let stops: Vec<serde_json::Value> = api_route::turn_stops(store)?
        .into_iter()
        .filter(|stop| stop.route == route.name)
        .map(|stop| serde_json::json!({"project": stop.project, "agent": stop.agent, "limit": stop.limit}))
        .collect();
    if !stops.is_empty() {
        shown["stoppedAtTurnLimit"] = stops.into();
    }
    Ok(shown)
}

/// The lines of one route for eyes, English and Chinese halves.
pub(crate) fn route_lines(route: &serde_json::Value) -> Vec<(String, String)> {
    let text = |name: &str| route[name].as_str().unwrap_or_default().to_owned();
    let count = |name: &str| route[name].as_u64().unwrap_or(0);
    let limit = |name: &str| match route[name].as_u64() {
        Some(limit) => (limit.to_string(), limit.to_string()),
        None => ("off".to_owned(), "已關閉".to_owned()),
    };
    let name = text("name");
    let entries = route["entries"].as_array().map_or(0, Vec::len);
    let used = count("dayUsed");
    let (turn, turn_zh) = limit("turnLimit");
    let (today, today_zh) = match route["dayLimit"].as_u64() {
        Some(day) => (
            format!("today {used} of {day} tokens"),
            format!("今日 {used} / {day} token"),
        ),
        None => (
            format!("today {used} tokens, day limit off"),
            format!("今日 {used} token，每日上限已關閉"),
        ),
    };
    let mut en = format!("route {name}: {entries} entries, {today}, per turn {turn}");
    let mut zh = format!("路由 {name}：{entries} 個項目，{today_zh}，每回合 {turn_zh}");
    for (field, word, word_zh) in [
        ("dayEstimated", "estimated", "其中估計"),
        ("dayCached", "cached input, not counted", "快取輸入（不計）"),
        ("dayFree", "of free models, not counted", "免費模型（不計）"),
    ] {
        let more = count(field);
        if more > 0 {
            en.push_str(&format!(", {more} {word}"));
            zh.push_str(&format!("，{word_zh} {more}"));
        }
    }
    if let Some(cost) = route["costReported"].as_f64() {
        en.push_str(&format!(", cost reported by the provider {cost:.6}"));
        zh.push_str(&format!("，供應商回報費用 {cost:.6}"));
    }
    let mut lines = vec![(en, zh)];
    let at_limit = route["atLimit"].as_array().map(|names| {
        names
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    });
    if let Some(until) = route["waitsUntil"].as_str() {
        let spent = at_limit.unwrap_or_default();
        lines.push((
            format!("{name} waits until {until}: today's limit is used up ({spent})"),
            format!("{name} 等到 {until}：今日上限已用完（{spent}）"),
        ));
    } else if let (Some(spent), Some(next)) = (at_limit, route["next"].as_u64()) {
        lines.push((
            format!("{name}: {spent} is at its limit; entry {next} takes over"),
            format!("{name}：{spent} 已達上限；由第 {next} 個項目接手"),
        ));
    }
    if !route["notice"].is_null() {
        let half = |key: &str| route["notice"][key].as_str().unwrap_or_default().to_owned();
        lines.push((half("text"), half("textZh")));
    }
    if route["reportsCachedInput"] == false {
        lines.push((text("cacheText"), text("cacheTextZh")));
    }
    for stop in route["stoppedAtTurnLimit"].as_array().into_iter().flatten() {
        let agent = stop["agent"].as_str().unwrap_or_default();
        let limit = stop["limit"].as_u64().unwrap_or(0);
        let raise = api_route::raise_command(&name, "turn-tokens", limit);
        lines.push((
            format!("{agent} stopped at the turn limit {limit} and waits for a raise: {raise}"),
            format!("{agent} 已達每回合上限 {limit}，等待調高：{raise}"),
        ));
    }
    lines
}

const CHARGE: (&str, &str) = (
    "the provider charges for every use; wefton limits tokens and turns, not money",
    "每次使用由供應商計費；wefton 只限制用量與回合，不限制金額",
);
const PI_NETWORK: (&str, &str) = (
    "pi agents always run without network access, with only the model relay inside: give work that needs the network to another runtime",
    "pi 代理一律在無網路的環境中執行，其中只有模型轉接：需要網路的工作請交給其他執行環境",
);

/// What the person should know about these routes: who bills, and that pi has
/// no network.
pub(crate) fn routes_message(agents: &[serde_json::Value]) -> (String, String) {
    let (mut en, mut zh) = (CHARGE.0.to_owned(), CHARGE.1.to_owned());
    if agents
        .iter()
        .any(|agent| agent["runtime"] == api_route::RUNTIME)
    {
        en = format!("{en}; {}", PI_NETWORK.0);
        zh = format!("{zh}；{}", PI_NETWORK.1);
    }
    (en, zh)
}

/// Every route with today's numbers, and the agents on the person's own key.
/// `None` when there is nothing to say.
pub fn api_routes_status(data_dir: &Path) -> Option<serde_json::Value> {
    let store = open_store(data_dir, data_dir.to_path_buf()).ok()?;
    let routes: Vec<serde_json::Value> = api_route::all(&store)
        .unwrap_or_default()
        .iter()
        .filter_map(|route| route_json(&store, route).ok())
        .collect();
    let agents = own_key_agents(data_dir);
    if routes.is_empty() && agents.is_empty() {
        return None;
    }
    let (en, zh) = routes_message(&agents);
    Some(serde_json::json!({
        "routes": routes,
        "agents": agents,
        "message": format!("{en} / {zh}"),
    }))
}

/// The agents on the person's own key as one line, or `None`.
pub(crate) fn agents_line(agents: &[serde_json::Value]) -> Option<(String, String)> {
    let mut names: Vec<String> = agents
        .iter()
        .map(|agent| {
            let field = |name: &str| agent[name].as_str().unwrap_or("?").to_owned();
            format!(
                "{}/{} ({}, {})",
                field("project"),
                field("agent"),
                field("runtime"),
                field("route")
            )
        })
        .collect();
    names.sort();
    (!names.is_empty()).then(|| {
        (
            format!("agents on own key: {}", names.join(", ")),
            format!("使用自己金鑰的代理：{}", names.join("、")),
        )
    })
}

/// The `status` lines for own-key agents and routes; empty when there is
/// nothing to say.
#[cfg_attr(
    test,
    allow(
        dead_code,
        reason = "the it target also compiles this file through a #[path] include that only uses status_with_quota"
    )
)]
pub fn human_api_routes(value: &serde_json::Value) -> String {
    let Some(shown) = value.get("apiRoutes") else {
        return String::new();
    };
    let agents = shown["agents"].as_array().cloned().unwrap_or_default();
    let mut lines: Vec<(String, String)> = agents_line(&agents).into_iter().collect();
    for route in shown["routes"].as_array().into_iter().flatten() {
        lines.extend(route_lines(route));
    }
    lines.push(routes_message(&agents));
    let mut out = String::from("\nAPI routes / API 路由:");
    for (en, zh) in lines {
        out.push_str(&format!("\n  {en} / {zh}"));
    }
    out
}

/// Opened home paths and tool folders a launch had to leave out. Absent when
/// there is nothing to say.
pub(crate) fn add_home_openings(report: &mut serde_json::Value, data_dir: &Path) {
    // The list `wefton home` keeps; shown as it is stored.
    if let Some(openings) = std::fs::read(data_dir.join("home-openings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(|list| list.as_array().is_some_and(|rows| !rows.is_empty()))
    {
        report["homeOpenings"] = openings;
    }
    let left_out = wefton_isolation_backends::launch_record::left_out_all(data_dir);
    if !left_out.is_empty() {
        report["homeLeftOut"] = serde_json::json!(left_out);
    }
}

/// The `status` lines for the above; empty when there is nothing to say.
#[allow(dead_code)] // compiled by path into a test that does not print it
pub fn human_home(value: &serde_json::Value) -> String {
    let text = |row: &serde_json::Value, key: &str| row[key].as_str().unwrap_or("").to_owned();
    let mut out = String::new();
    for row in value["homeOpenings"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "\nOpened home path / 已開放的家目錄路徑: {} ({}, {} {})",
            text(row, "path"),
            text(row, "project"),
            text(row, "by"),
            text(row, "at"),
        ));
    }
    for row in value["homeLeftOut"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "\nLeft out of the last launch / 上次啟動未放回: {} ({})",
            text(row, "path"),
            text(row, "agent"),
        ));
    }
    out
}

/// Names every project's mod, its version, the short digest and the review
/// settings that really apply, saying whether the project or the mod won.
fn mods_status(projects: &dyn ProjectService) -> serde_json::Value {
    use wefton_foundation::core_error::JsonValue;
    let mut mods = serde_json::Map::new();
    let Ok(list) = projects.projects() else {
        return serde_json::Value::Object(mods);
    };
    for project in list {
        let selection = match &project.policy {
            JsonValue::Object(policy) => policy
                .get("mod")
                .and_then(wefton_mods::ModSelection::from_json),
            _ => None,
        }
        .unwrap_or_else(wefton_mods::core::builtin_selection);
        let effective = wefton_mods::effective_review(&project.policy);
        let sentence = wefton_mods::review_mode_sentence(
            &effective.mode,
            matches!(
                effective.mode_source,
                wefton_mods::SettingSource::Project | wefton_mods::SettingSource::Setup
            ),
        );
        mods.insert(
            project.id.clone(),
            serde_json::json!({
                "id": selection.id,
                "version": selection.version,
                "digest": selection.digest,
                "digestShort": wefton_mods::short_digest(&selection.digest),
                "reviewMode": {
                    "value": effective.mode,
                    "source": effective.mode_source.as_str(),
                    "modValue": effective.mod_mode,
                    "sentence": sentence.0,
                    "sentenceZh": sentence.1,
                },
                "maxReworkRounds": {
                    "value": effective.max_rework_rounds,
                    "source": effective.rounds_source.as_str(),
                    "modValue": effective.mod_max_rework_rounds,
                },
            }),
        );
    }
    serde_json::Value::Object(mods)
}

/// JSON array of queued-message waits across all projects: project,
/// agent, oldest sequence, the stable reason token, the bilingual wait
/// text, the row's detail, and whether the waiting agent can start
/// (the one start function over its stored runtime, role, model and
/// effort, so a spawn failure names its repair). Every `status` path
/// (fast, full, and Windows) splices this in so a queued message stays
/// visible outside `runner status`. Waiting rows live in each project's
/// own store, so every listed project is read; projects that vanish
/// mid-read are skipped.
pub fn leader_waiting_json(state: &dyn StatePorts, projects: &[String]) -> String {
    use wefton_agents::runner_svc::wake::{
        all_waiting, parse_waiting_reason, waiting_reason_human,
    };
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer,
    };
    let catalog: Vec<CatalogRow> = state
        .store()
        .get("model-policy", "policy")
        .ok()
        .flatten()
        .and_then(|row| {
            wefton_model_rules::model_policy::decode_model_policy(
                &wefton_foundation::core_error::JsonValue::Object(row.fields),
            )
            .ok()
        })
        .map(|policy| {
            // Rows a replaced binary or a changed sign-in left
            // behind read as no list, like the launch judges them.
            // (External crates only: the shared test pack compiles
            // this file standalone.)
            let inventory =
                wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
                    .unwrap_or_default();
            let live = wefton_models::models_catalog::catalog_view(
                policy.catalog,
                &inventory,
                state.store(),
            )
            .current;
            live.into_iter()
                .map(|entry| CatalogRow {
                    model: entry.model,
                    cli_id: entry.cli_id,
                    efforts: entry.efforts,
                    namespace: entry.cli,
                })
                .collect()
        })
        .unwrap_or_default();
    let mut ids: Vec<&str> = projects.iter().map(String::as_str).collect();
    ids.sort();
    let mut waits: Vec<serde_json::Value> = Vec::new();
    for id in ids {
        let Ok(store) = state.project_store(id) else {
            continue;
        };
        match wefton_messages::task_lifecycle::dependency_status(state, id) {
            Ok(tasks) => {
                use wefton_messages::task_lifecycle::dependency_choice;
                for (task, decision) in tasks {
                    let agent = match task.fields.get("assignee") {
                        Some(wefton_foundation::core_error::JsonValue::String(agent)) => {
                            agent.as_str()
                        }
                        _ => "",
                    };
                    let mut details = decision
                        .closed
                        .iter()
                        .map(|upstream| dependency_choice(id, &task.id, upstream))
                        .collect::<Vec<_>>();
                    if !decision.waiting.is_empty() {
                        let ids = decision.waiting.join(", ");
                        details.push(format!(
                            "Task {} waits for {ids} to reach main / 任務 {} 等待 {ids} 進 main",
                            task.id, task.id
                        ));
                    }
                    if !details.is_empty() {
                        waits.push(serde_json::json!({
                            "project": id, "agent_id": agent, "task": task.id,
                            "reason": if decision.closed.is_empty() { "upstream_waiting" } else { "upstream_closed" },
                            "detail": details.join("\n"),
                        }));
                    }
                }
            }
            Err(error) => waits.push(serde_json::json!({
                "project": id,
                "reason": "dependency_status_unavailable",
                "detail": error.message,
            })),
        }
        // Unknown network stays unknown: only a stored Full policy
        // constrains the verdict (on Windows a guessed value would
        // refuse every wait).
        let network: Option<String> = state
            .store()
            .get("projects", id)
            .ok()
            .flatten()
            .as_ref()
            .and_then(|row| wefton_contracts::launch_answer::project_network(&row.fields))
            .map(str::to_owned);
        for wait in all_waiting(store) {
            let agent = store.get("agents", &wait.agent_id).ok().flatten();
            let field = |key: &str| {
                agent.as_ref().and_then(|record| {
                    record.fields.get(key).and_then(|value| match value {
                        wefton_foundation::core_error::JsonValue::String(text) => {
                            Some(text.clone())
                        }
                        _ => None,
                    })
                })
            };
            let (startable, start_reason, start_repair) = match answer(&StartQuery {
                runtime: field("runtimePluginId").as_deref().unwrap_or_default(),
                role: field("role").as_deref().unwrap_or("worker"),
                os: std::env::consts::OS,
                model: field("modelId").as_deref(),
                effort: field("effort").as_deref(),
                network: network.as_deref(),
                machine: MachineFacts::default(),
                catalog: &catalog,
                acp: wefton_contracts::acp_live_facts::acp_input_for(
                    std::env::consts::OS,
                    field("runtimePluginId").as_deref().unwrap_or_default(),
                    None,
                    &catalog,
                    field("modelId").as_deref(),
                ),
                agent: Some(wait.agent_id.as_str()),
            }) {
                StartAnswer::Launch(_) => (true, None, None),
                StartAnswer::Refused(refusal) => {
                    (false, Some(refusal.reason.to_owned()), refusal.repair)
                }
            };
            waits.push(serde_json::json!({
                "project": wait.project_id,
                "agent_id": wait.agent_id,
                "oldest_seq": wait.oldest_seq,
                "reason": wait.reason,
                "detail": waiting_reason_human(&parse_waiting_reason(&wait.reason)),
                "error": wait.error,
                "startable": startable,
                "startReason": start_reason,
                "startRepair": start_repair,
            }));
        }
    }
    serde_json::Value::Array(waits).to_string()
}

/// Join current policy to the latest matching change. A short audit tail
/// must never hide a reduced mode or blame the last unrelated editor.
fn policy_notices(
    state: &dyn StatePorts,
    projects: &[String],
    reduced: &[(String, &str, String)],
) -> Vec<String> {
    use wefton_foundation::core_error::JsonValue;
    fn at<'a>(mut value: &'a JsonValue, keys: &[&str]) -> Option<&'a str> {
        for key in keys {
            value = wefton_feature_ports::required_checks::object(value)?.get(*key)?;
        }
        match value {
            JsonValue::String(name) => Some(name),
            _ => None,
        }
    }
    let visible: std::collections::BTreeSet<_> = projects.iter().map(String::as_str).collect();
    let records = state
        .audit()
        .read_tail(256, &mut |_| {})
        .unwrap_or_default();
    let mut latest = std::collections::BTreeMap::new();
    let mut history = Vec::new();
    for event in records.iter().rev() {
        let Some(id) = at(&event.scope, &[])
            .and_then(|s| s.strip_prefix("project:"))
            .or_else(|| at(&event.scope, &["projectId"]))
            .filter(|id| visible.contains(id))
        else {
            continue;
        };
        let detail = || {
            let time = wefton_usage_rules::present::quota_utc_timestamp(event.ts);
            let actor: String = event
                .actor
                .chars()
                .take(128)
                .flat_map(char::escape_default)
                .collect();
            format!("{time} by {actor}")
        };
        let setting = match event.action.as_str() {
            "project.open" => Some(("review", at(&event.data, &["reviewMode"]))),
            "policy.review_mode_set" => Some(("review", at(&event.data, &["after"]))),
            "policy.limits_set" => {
                let before = at(&event.data, &["changes", "review", "before", "diversity"]);
                let after = at(&event.data, &["changes", "review", "after", "diversity"]);
                (before != after).then_some(("review.diversity", after))
            }
            "policy.checks_set"
            | "task.required_checks_waived"
            | "task.close.waive"
            | "review.diversity_override"
                if history.len() < 8 =>
            {
                let action = match event.action.as_str() {
                    "policy.checks_set" => "checks set / 設定檢查",
                    "task.required_checks_waived" => "checks waived / 豁免檢查",
                    "task.close.waive" => "review waived / 豁免審查",
                    _ => "review diversity overridden / 覆寫跨廠商審查",
                };
                let task = at(&event.scope, &["taskId"])
                    .map(|task| format!(" {task}"))
                    .unwrap_or_default();
                history.push(format!("{id}{task} {action} at {}", detail()));
                None
            }
            _ => None,
        };
        if let Some((key, value)) = setting {
            latest.entry((id, key)).or_insert_with(|| (value, detail()));
        }
    }
    let mut notices = Vec::new();
    for (id, key, mode) in reduced {
        let source = match latest.get(&(id.as_str(), *key)) {
            Some((Some(value), detail)) if *value == mode.as_str() => format!("since {detail}"),
            _ => "time and actor unavailable in recent audit / 近期紀錄無時間與設定者".into(),
        };
        notices.push(format!("{id} {key} {mode} {source}"));
    }
    notices.extend(history);
    notices
}

/// Add to a `status` JSON report the settings each project changed
/// (`projectSettings`) and the projects whose review mode is off (`reviewOff`).
/// Use the same effective mode as report delivery.
/// Nothing is added while every project runs on the defaults.
pub fn inject_review_off(
    report: String,
    state: &dyn StatePorts,
    projects: &[String],
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let mut off: Vec<&str> = Vec::new();
    let mut reduced = Vec::new();
    let mut changed = serde_json::Map::new();
    for id in projects {
        let Ok(Some(record)) = state.store().get("projects", id) else {
            continue;
        };
        // A legacy migration that cannot run must not fail a read:
        // report from the record as stored (legacy keys still read).
        let record = wefton_projects::project_store::migrate_review_mode(state, record.clone())
            .unwrap_or(record);
        let Some(JsonValue::Object(policy)) = record.fields.get("policy") else {
            continue;
        };
        let value = &record.fields["policy"];
        let mode = wefton_mods::resolve::effective_review(value).mode;
        if mode == "off" {
            off.push(id);
        }
        if mode != "standard" {
            reduced.push((id.clone(), "review", mode));
        }
        // Reduced diversity is a StoredAnswer (yes: same vendor may
        // review its own work; off: the vendor does not matter), not a
        // pair of strings: `runtime`, `model` and `keep` are off's
        // aliases and must flag the notice too.
        if let Some(mode) = wefton_feature_ports::launch_judge::diversity(Some(value)) {
            let answer = wefton_contracts::review_choice::StoredAnswer::of_diversity(Some(mode));
            if matches!(
                answer,
                wefton_contracts::review_choice::StoredAnswer::Yes
                    | wefton_contracts::review_choice::StoredAnswer::Off
            ) {
                reduced.push((id.clone(), "review.diversity", mode.to_owned()));
            }
        }
        let mut settings = serde_json::Map::new();
        for key in ["limits", "review"] {
            let Some(value @ JsonValue::Object(map)) = policy.get(key) else {
                continue;
            };
            let text = wefton_storage::st_audit_log::canonical_json(value);
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Object(mut fields)) if key == "limits" => {
                    settings.append(&mut fields);
                }
                Ok(serde_json::Value::Object(fields)) if key == "review" && !map.is_empty() => {
                    let review = settings
                        .entry(key.to_owned())
                        .or_insert_with(|| serde_json::json!({}));
                    if let Some(existing) = review.as_object_mut() {
                        existing.extend(fields);
                    } else {
                        *review = serde_json::Value::Object(fields);
                    }
                }
                _ => {}
            }
        }
        if !settings.is_empty() {
            changed.insert(id.clone(), settings.into());
        }
    }
    off.sort_unstable();
    let mut head = String::new();
    let notices = policy_notices(state, projects, &reduced);
    if !notices.is_empty() {
        head.push_str(&format!(
            "\"policyNotices\":{},",
            serde_json::json!(notices)
        ));
    }
    if !off.is_empty() {
        head.push_str(&format!("\"reviewOff\":{},", serde_json::json!(off)));
    }
    if !changed.is_empty() {
        head.push_str(&format!(
            "\"projectSettings\":{},",
            serde_json::Value::Object(changed)
        ));
    }
    Ok(match report.strip_prefix('{') {
        Some(rest) if !head.is_empty() => format!("{{{head}{rest}"),
        _ => report,
    })
}

/// The one command that sets a project's checks. The open answer, status
/// and task create all name this same command. It lives here because
/// status is also built where the command module cannot be reached.
pub(crate) fn set_command(project: &str, file: &str, actor: Option<&str>, data: &Path) -> String {
    let command =
        wefton_foundation::next_command::PrintedCommand::wefton(&["project", "checks", "set"])
            .flag("project", project)
            .flag("file", file);
    let command = match actor {
        Some(actor) => command.flag("actor", actor),
        None => command.flag_raw("actor", "human:<name>"),
    };
    command.flag("data-dir", data.to_string_lossy()).to_string()
}

/// The one command that requires a trialed check. Pure text; the check
/// itself only trials on Linux.
pub(crate) fn require_command(
    project: &str,
    check: &str,
    actor: Option<&str>,
    data: &Path,
) -> String {
    let command =
        wefton_foundation::next_command::PrintedCommand::wefton(&["project", "checks", "require"])
            .flag("project", project)
            .flag("check", check);
    let command = match actor {
        Some(actor) => command.flag("actor", actor),
        None => command.flag_raw("actor", "human:<name>"),
    };
    command.flag("data-dir", data.to_string_lossy()).to_string()
}

/// The shortest checks file `project checks set` accepts: one check with
/// only its command. Shown wherever the set command is printed without a
/// file that exists, so the typed command can succeed after one write.
pub(crate) const CHECKS_FILE_MINIMAL: &str = r#"{"test":{"argv":["sh","./test.sh"]}}"#;

/// Defined check names from both policy keys, sorted, at most 20. The
/// trial writes at most 20 definitions, so this never grows the answers.
pub(crate) fn definition_names(policy: &wefton_foundation::core_error::JsonValue) -> Vec<String> {
    use wefton_foundation::core_error::JsonValue;
    let mut names = std::collections::BTreeSet::new();
    if let JsonValue::Object(policy) = policy {
        for key in ["checks", "sandbox_checks"] {
            if let Some(JsonValue::Object(definitions)) = policy.get(key) {
                names.extend(definitions.keys().cloned());
            }
        }
    }
    names.into_iter().take(20).collect()
}

/// What a found check did on main, in plain words: `None` is a check
/// whose trial has no row yet. Only a pass reads as passed; anything
/// else with a row did not pass, except `not_tried`, which never ran.
pub(crate) fn found_state_words(outcome: Option<&str>) -> (&'static str, &'static str) {
    match outcome {
        None => ("trial running", "正在試跑"),
        Some("passed") => ("passed on main", "於 main 通過"),
        Some("not_tried") => ("not tried yet on main", "於 main 尚未試跑"),
        _ => ("did not pass on main", "於 main 未通過"),
    }
}

/// The sentence and the one command for a found check that is not
/// required: a running trial names the set command that changes it, a
/// tried one the require command that adopts it. `scope` names the
/// project in the sentence when the answer covers several; task create
/// leaves it out. Returns English, Traditional Chinese, and the command.
pub(crate) fn found_sentence(
    project: &str,
    check: &str,
    outcome: Option<&str>,
    actor: Option<&str>,
    data: &Path,
    scope: bool,
) -> (String, String, String) {
    let (state_en, state_zh) = found_state_words(outcome);
    let scope_en = if scope {
        format!(" on {project}")
    } else {
        String::new()
    };
    let scope_zh = if scope {
        format!("在 {project} ")
    } else {
        String::new()
    };
    if outcome.is_none() {
        let command = set_command(project, "checks.json", actor, data);
        (
            format!("found check {check}{scope_en}, {state_en}; to change it: {command}"),
            format!("{scope_zh}找到檢查 {check}，{state_zh}；若要變更，請執行：{command}"),
            command,
        )
    } else {
        let command = require_command(project, check, actor, data);
        (
            format!("found check {check}{scope_en} {state_en}; to require it: {command}"),
            format!("{scope_zh}找到檢查 {check}，{state_zh}；若要採用，請執行：{command}"),
            command,
        )
    }
}

/// The sentence and the set command for a project without any check.
pub(crate) fn none_sentence(
    project: &str,
    actor: Option<&str>,
    data: &Path,
) -> (String, String, String) {
    let command = set_command(project, "checks.json", actor, data);
    (
        format!(
            "no project checks configured for {project}: only a reviewer looks at the work, unless a task says what to run. Describe your checks in checks.json (see docs/checks.md), then run: {command}"
        ),
        format!(
            "專案 {project} 未設定專案檢查：除非任務指定要執行的指令，否則只有審查者會檢視成果。請在 checks.json 中定義檢查（見 docs/checks.zh-TW.md），然後執行：{command}"
        ),
        command,
    )
}

/// Projects without any checks, sorted. The discovery result stands in
/// the `status` answer, never as a notice. Detected projects are covered
/// by `checksTrialPending` and the required list instead. Absent when
/// every project has checks. Each entry carries the sentence and the set
/// command, so the leading agent reads both from this JSON.
pub fn inject_checks_none(
    report: String,
    state: &dyn StatePorts,
    projects: &[String],
    data: &std::path::Path,
) -> String {
    use wefton_foundation::core_error::JsonValue;
    let mut missing: Vec<serde_json::Value> = Vec::new();
    for id in projects {
        let Ok(Some(record)) = state.store().get("projects", id) else {
            continue;
        };
        let source = match record.fields.get("checksSource") {
            Some(JsonValue::String(source)) => Some(source.as_str()),
            _ => None,
        };
        if matches!(source, Some("file" | "detected")) {
            continue;
        }
        let policy = record.fields.get("policy").unwrap_or(&JsonValue::Null);
        if !wefton_feature_ports::required_checks::configured(policy).is_empty() {
            continue;
        }
        let (message, message_zh_tw, command) = none_sentence(id, None, data);
        missing.push(serde_json::json!({
            "project": id,
            "message": message,
            "message_zh_tw": message_zh_tw,
            "command": command,
        }));
    }
    if missing.is_empty() {
        return report;
    }
    missing.sort_by(|a, b| a["project"].as_str().cmp(&b["project"].as_str()));
    let head = format!("\"checksNone\":{},", serde_json::Value::Array(missing));
    match report.strip_prefix('{') {
        Some(rest) => format!("{{{head}{rest}"),
        None => report,
    }
}

/// Found checks that wait for the person's word, per project: a trial
/// still running, a trial that did not pass, or a pass that is not
/// required. Each entry carries its state, the sentence and the one
/// command that requires it or changes it, so no prompt is ever needed.
/// Absent when nothing waits.
pub fn inject_checks_trial(
    report: String,
    state: &dyn StatePorts,
    projects: &[String],
    data: &std::path::Path,
) -> String {
    use wefton_foundation::core_error::JsonValue;
    let mut pending = serde_json::Map::new();
    for id in projects {
        let Ok(Some(record)) = state.store().get("projects", id) else {
            continue;
        };
        let policy = record.fields.get("policy").unwrap_or(&JsonValue::Null);
        let required = wefton_feature_ports::required_checks::configured(policy);
        let trials = match record.fields.get("checkTrials") {
            Some(JsonValue::Object(trials)) => Some(trials),
            _ => None,
        };
        let mut waiting: Vec<serde_json::Value> = Vec::new();
        for name in definition_names(policy) {
            if required.iter().any(|kept| *kept == name) {
                continue;
            }
            let outcome = trials
                .and_then(|rows| rows.get(&name))
                .and_then(|row| match row {
                    JsonValue::Object(row) => match row.get("outcome") {
                        Some(JsonValue::String(outcome)) => Some(outcome.as_str()),
                        _ => None,
                    },
                    _ => None,
                });
            let (message, message_zh_tw, command) =
                found_sentence(id, &name, outcome, None, data, true);
            waiting.push(serde_json::json!({
                "check": name,
                "outcome": outcome.unwrap_or("trial_running"),
                "message": message,
                "message_zh_tw": message_zh_tw,
                "command": command,
            }));
        }
        if waiting.is_empty() {
            continue;
        }
        pending.insert(id.clone(), serde_json::Value::Array(waiting));
    }
    if pending.is_empty() {
        return report;
    }
    let head = format!(
        "\"checksTrialPending\":{},",
        serde_json::Value::Object(pending)
    );
    match report.strip_prefix('{') {
        Some(rest) => format!("{{{head}{rest}"),
        None => report,
    }
}

/// Splice the waiting array into a `status` JSON report object.
pub fn inject_leader_waiting(report: &str, waiting: &str) -> String {
    match report.strip_prefix('{') {
        Some(rest) => format!("{{\"leaderWaiting\":{waiting},{rest}"),
        None => report.to_string(),
    }
}

pub(crate) fn inject_task_tiers(
    report: &str,
    state: &dyn StatePorts,
    projects: &[String],
) -> String {
    use wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER;
    use wefton_foundation::core_error::JsonValue;

    let mut tasks = Vec::new();
    let mut answer_no_change = Vec::new();
    let mut truncated = projects.len() > 50;
    for project in projects.iter().take(50) {
        let Ok(store) = state.project_store(project) else {
            truncated = true;
            continue;
        };
        // Keep the rows already seen when either list fills. A bounded
        // all-or-nothing query loses every match on the first excess row.
        let mut after = String::new();
        const PAGE: usize = 200;
        const PAGES: usize = 2_000 / PAGE;
        for page in 1..=PAGES {
            let Ok(rows) = store.list_page("tasks", &after, PAGE) else {
                truncated = true;
                break;
            };
            for row in &rows {
                if !wefton_feature_ports::task_wait::delivery_task(row) {
                    continue;
                }
                let Some(JsonValue::String(state)) = row.fields.get("state") else {
                    continue;
                };
                let answer = row.fields.get("answerNoChange") == Some(&JsonValue::Bool(true));
                let (list, limit) = match state.as_str() {
                    "DONE" if answer => (&mut answer_no_change, 20),
                    "PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED" | "VERIFIED" => {
                        (&mut tasks, 200)
                    }
                    _ => continue,
                };
                if list.len() == limit {
                    truncated = true;
                    continue;
                }
                let tier = match row.fields.get("tier") {
                    Some(JsonValue::String(tier)) => tier,
                    _ => DEFAULT_TASK_TIER,
                };
                let mut item = serde_json::json!({"project":project, "taskId":row.id, "tier":tier});
                if answer {
                    item["answerNoChange"] = serde_json::json!(true);
                }
                if state == "DONE" {
                    item["state"] = serde_json::json!("DONE");
                }
                list.push(item);
            }
            if rows.len() < PAGE {
                break;
            }
            after.clone_from(&rows[PAGE - 1].id);
            if page == PAGES {
                truncated = true;
            }
        }
    }
    let Some(rest) = report.strip_prefix('{') else {
        return report.to_owned();
    };
    let mut head = String::new();
    if !tasks.is_empty() || truncated {
        head.push_str(&format!(
            "\"taskTiers\":{},\"taskTiersTruncated\":{truncated},",
            serde_json::Value::Array(tasks)
        ));
    }
    if !answer_no_change.is_empty() {
        head.push_str(&format!(
            "\"answerNoChange\":{},",
            serde_json::Value::Array(answer_no_change)
        ));
    }
    if head.is_empty() {
        report.to_owned()
    } else {
        format!("{{{head}{rest}")
    }
}

/// The task-tier lines for human status.
pub(crate) fn human_task_tiers(value: &serde_json::Value) -> Vec<String> {
    let mut lines: Vec<_> = value["taskTiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let mark = if row["answerNoChange"] == true {
                " (answer, no change / 僅回答、無變更)"
            } else {
                ""
            };
            Some(format!(
                "Task / 任務 {} {}{mark}",
                row["taskId"].as_str()?,
                row["tier"].as_str()?
            ))
        })
        .collect();
    if value["taskTiersTruncated"] == true {
        lines.push("Task tier list shortened / 任務等級清單已截短".into());
    }
    for row in value["answerNoChange"].as_array().into_iter().flatten() {
        if let (Some(id), Some(tier)) = (row["taskId"].as_str(), row["tier"].as_str()) {
            lines.push(format!(
                "Task / 任務 {id} {tier} DONE (answer, no change / 僅回答、無變更)"
            ));
        }
    }
    lines
}

#[cfg(target_os = "linux")]
pub(crate) fn observe_runner_daemon(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<wefton_agents::runner_svc::RunnerDaemonObservation, WeftonError> {
    wefton_agents::runner_svc::observe_daemon(
        store,
        project,
        &wefton_process::runtime_probe::LocalExecutableProbe,
        &wefton_process::native_runner_host(None)?,
        &wefton_process::tree_supervision::native_tree_supervisor(false),
    )
}

/// Add a restart summary for each project whose runner is known to be stopped.
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub(crate) fn inject_runner_waiting_with(
    report: &str,
    state: &dyn StatePorts,
    projects: &[String],
    running: impl Fn(&dyn wefton_state_ports::store::StorePort, &str) -> Result<bool, WeftonError>,
    start: impl Fn(&str) -> String,
) -> String {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::Bounded;
    let mut ids = projects.to_vec();
    ids.sort();
    let mut summaries = Vec::new();
    for id in ids {
        let Ok(store) = state.project_store(&id) else {
            continue;
        };
        if !matches!(running(store, &id), Ok(false)) {
            continue;
        }
        let Ok(Bounded::Complete(tasks)) = store.list_bounded("tasks", &|row| {
            wefton_feature_ports::task_wait::delivery_task(row) && matches!(row.fields.get("projectId"), Some(JsonValue::String(project)) if project == &id)
                && matches!(row.fields.get("state"), Some(JsonValue::String(state)) if matches!(state.as_str(), "PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED" | "VERIFIED"))
        }, 4096, 65536) else { continue; };
        // A project with nothing waiting is not reported: there is nothing to
        // start a runner for.
        if tasks.is_empty() {
            continue;
        }
        summaries.push(serde_json::json!({
            "project": id,
            "waitingTasks": tasks.len(),
            "runnerRunning": false,
            "startCommand": start(&id),
        }));
    }
    if summaries.is_empty() {
        return report.to_owned();
    }
    match report.strip_prefix('{') {
        Some(rest) => format!(
            "{{\"runnerWaiting\":{},{rest}",
            serde_json::Value::Array(summaries)
        ),
        None => report.to_owned(),
    }
}

pub fn human_runner_waiting(value: &serde_json::Value) -> Vec<String> {
    value
        .get("runnerWaiting")
        .and_then(|rows| rows.as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(format!(
                "{project}: {count} tasks waiting; runner not running; start: {command} / {count} 個任務等待中；執行器未執行；啟動指令：{command}",
                project = row.get("project")?.as_str()?,
                count = row.get("waitingTasks")?.as_u64()?,
                command = row.get("startCommand")?.as_str()?
            ))
        })
        .collect()
}

/// How far back `status` looks for wrong copies.
const WRONG_COPY_WINDOW: usize = 2000;

/// Splice `wrongCopies` into a `status` report: how often, in the newest audit
/// records, an agent's reply was not taken because a copied value was wrong.
/// Nothing is added when there was none.
pub fn inject_wrong_copies(report: &str, state: &dyn StatePorts) -> String {
    let Ok(records) = state.audit().read_tail(WRONG_COPY_WINDOW, &mut |_| {}) else {
        return report.to_string();
    };
    let field = |data: &wefton_foundation::core_error::JsonValue, key: &str| match data {
        wefton_foundation::core_error::JsonValue::Object(fields) => match fields.get(key) {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let mut counts = std::collections::BTreeMap::<&str, u64>::new();
    for record in records {
        let key = match record.action.as_str() {
            // Only the failures a copied value causes: a wrong task id or seat.
            "dispatch.apply_failed" => {
                let reason = field(&record.data, "reason");
                if !reason.contains("dispatch task mismatch") && !reason.contains("agent not found")
                {
                    continue;
                }
                "dispatchLine"
            }
            "review.verdict_correction" if field(&record.data, "cause") == "wrong_task_id" => {
                "verdictLine"
            }
            "worker.report_unregistered" => match field(&record.data, "reason").as_str() {
                "worker_report_task_mismatch" => "reportTaskId",
                "worker_complete_tip_missing" | "report_tip_mismatch" => "reportTip",
                _ => continue,
            },
            _ => continue,
        };
        *counts.entry(key).or_default() += 1;
    }
    match report.strip_prefix('{') {
        Some(rest) if !counts.is_empty() => {
            format!("{{\"wrongCopies\":{},{rest}", serde_json::json!(counts))
        }
        _ => report.to_string(),
    }
}

/// The `status` human line for wrong copies; empty when there were none.
pub fn human_wrong_copies(value: &serde_json::Value) -> String {
    match value.get("wrongCopies") {
        Some(counts) => format!("\nWrong copies / 抄錯次數: {counts}"),
        None => String::new(),
    }
}

/// The `status` human line for waits: `none / 無` when no message
/// waits, otherwise one `project agent (token): detail` entry per
/// wait, with a cannot-start note when the waiting agent itself
/// cannot start.
pub fn human_leader_waiting(value: &serde_json::Value) -> String {
    use wefton_agents::runner_svc::WaitingReason;
    use wefton_agents::runner_svc::wake::waiting_reason_human;
    let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
    let fallback = waiting_reason_human(&WaitingReason::LeaderIdentityOnly);
    let mut entries = Vec::new();
    if let Some(waits) = value.get("leaderWaiting").and_then(|v| v.as_array()) {
        for wait in waits {
            let project = wait
                .get("project")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let agent = wait
                .get("agent_id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let reason = wait.get("reason").and_then(|v| v.as_str()).unwrap_or(token);
            let detail = wait
                .get("detail")
                .and_then(|v| v.as_str())
                .unwrap_or(fallback);
            let mut entry = format!("{project} {agent} ({reason}): {detail}");
            if reason == "spawn_failed"
                && let Some(error) = wait["error"].as_str()
            {
                let short: String = error
                    .chars()
                    .take(1200)
                    .filter(|c| !c.is_control())
                    .collect();
                let safe = wefton_foundation::redact::scrub_secrets(
                    &short,
                    &wefton_foundation::redact::held_value_registry(),
                );
                entry.push_str(&format!(" — {safe}"));
            }
            if wait.get("startable").and_then(|v| v.as_bool()) == Some(false) {
                let cause = wait
                    .get("startReason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                entry.push_str(&format!("; cannot start: {cause} / 無法啟動：{cause}"));
            }
            entries.push(entry);
        }
    }
    if entries.is_empty() {
        "none / 無".to_string()
    } else {
        entries.join("; ")
    }
}

/// Add the build caches' size, limit and last eviction to a status
/// report; nothing is added before the first maintenance pass.
// A test that includes this file does not call it.
#[allow(dead_code)]
pub(crate) fn inject_build_cache(report: String, data_dir: &std::path::Path) -> String {
    #[cfg(target_os = "linux")]
    {
        let caches = wefton_host_state::cargo_targets::cache_reports(data_dir);
        if !caches.is_empty()
            && let Some(body) = report.trim_end().strip_suffix('}')
        {
            return format!(
                "{body},\"buildCache\":{}}}",
                serde_json::Value::Array(caches)
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = data_dir;
    report
}

/// The same for `status --human`.
// A test that includes this file does not call it.
#[allow(dead_code)]
pub(crate) fn write_build_cache(
    value: &serde_json::Value,
    out: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    for cache in value["buildCache"].as_array().into_iter().flatten() {
        let mb = |key: &str| cache[key].as_u64().unwrap_or(0) / (1024 * 1024);
        writeln!(
            out,
            "build cache / 建置快取 {}: {} MB of {} MB; last eviction / 上次清除: {}",
            cache["project"].as_str().unwrap_or("-"),
            mb("bytes"),
            mb("limitBytes"),
            cache["lastEviction"]["reason"].as_str().unwrap_or("-"),
        )?;
        if let Some(hint) = cache["hint"].as_str() {
            writeln!(out, "  {hint}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn runner_program_comparison_checks_bytes_and_live_disk_identity() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old");
        let disk = root.path().join("disk");
        std::fs::write(&old, b"abc").unwrap();
        std::fs::write(&disk, b"abc").unwrap();
        let old_file = std::fs::File::open(&old).unwrap();
        let disk_file = std::fs::File::open(&disk).unwrap();
        assert_eq!(
            runner_binary_difference(&old_file, &disk_file, &disk),
            Some(false)
        );
        std::fs::write(&disk, b"abd").unwrap();
        assert_eq!(
            runner_binary_difference(&old_file, &disk_file, &disk),
            Some(true)
        );
        let replacement = root.path().join("replacement");
        std::fs::write(&replacement, b"abc").unwrap();
        std::fs::rename(&replacement, &disk).unwrap();
        assert_eq!(runner_binary_difference(&old_file, &disk_file, &disk), None);
    }

    #[test]
    fn status_seats_show_what_each_vendor_seat_runs_on() {
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let data_dir = tempfile::tempdir().unwrap();
        let text = JsonValue::String;
        open_store(data_dir.path(), data_dir.path().to_path_buf())
            .unwrap()
            .insert(
                "projects",
                &InsertRecord {
                    id: "p1".into(),
                    fields: [("name".to_string(), text("P".into()))].into(),
                },
            )
            .unwrap();
        let store =
            open_store(data_dir.path(), data_dir.path().join("projects").join("p1")).unwrap();
        let agent = |id: &str, runtime: &str, model: Option<&str>, status: &str| {
            let mut fields = std::collections::BTreeMap::from([
                ("name".to_string(), text(id.into())),
                ("runtimePluginId".to_string(), text(runtime.into())),
                ("status".to_string(), text(status.into())),
            ]);
            match model {
                Some(name) => {
                    fields.insert("modelId".to_string(), text(name.into()));
                }
                None => {
                    fields.insert("modelId".to_string(), JsonValue::Null);
                }
            }
            store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .unwrap();
        };
        agent("named", "meta.muse", Some("muse-spark-1.3"), "IDLE");
        agent("named-told", "openai.codex", Some("requested"), "IDLE");
        agent("told", "openai.codex", None, "IDLE");
        agent("silent", "xai.grok", None, "IDLE");
        agent("old", "meta.muse", None, "retired");
        agent("keyed", "api.route", None, "IDLE");
        store
            .insert(
                wefton_feature_ports::launch_judge::RUN_RECORDS,
                &InsertRecord {
                    id: "run1".into(),
                    fields: [
                        ("agentId".to_string(), text("told".into())),
                        ("runtimeId".to_string(), text("openai.codex".into())),
                        ("action".to_string(), text("send_turn".into())),
                        ("tokensModel".to_string(), text("gpt-6.1-terra".into())),
                        ("at".to_string(), text("2026-01-02T00:00:00Z".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let mut row = store
            .get(wefton_feature_ports::launch_judge::RUN_RECORDS, "run1")
            .unwrap()
            .unwrap();
        row.fields
            .insert("agentId".into(), text("named-told".into()));
        row.fields
            .insert("accountLabel".into(), text("second".into()));
        store
            .insert(
                wefton_feature_ports::launch_judge::RUN_RECORDS,
                &InsertRecord {
                    id: "run2".into(),
                    fields: row.fields,
                },
            )
            .unwrap();
        let seats = vendor_seat_agents(data_dir.path());
        assert_eq!(seats.len(), 4);
        let shown = |agent: &str| {
            seats
                .iter()
                .find(|row| row["agent"] == agent)
                .unwrap_or_else(|| panic!("seat {agent}: {seats:?}"))
                .clone()
        };
        assert_eq!(shown("named")["model"], "muse-spark-1.3");
        assert_eq!(shown("named")["modelZh"], "muse-spark-1.3");
        assert_eq!(shown("told")["model"], "vendor default: gpt-6.1-terra");
        assert_eq!(shown("told")["modelZh"], "廠商預設：gpt-6.1-terra");
        assert_eq!(shown("silent")["model"], "vendor default (not told)");
        assert_eq!(shown("silent")["modelZh"], "廠商預設（未告知）");
        assert_eq!(shown("named-told")["model"], "gpt-6.1-terra");
        let rendered = human_vendor_seats(&serde_json::json!({ "seats": seats }));
        assert!(rendered.contains("p1/named-told (openai.codex#second): gpt-6.1-terra"));
    }

    #[test]
    fn an_api_key_sign_in_is_named_and_the_key_is_not() {
        let data = tempfile::tempdir().unwrap();
        let codex = data.path().join("logins/openai.codex");
        let muse = data.path().join("logins/meta.muse/muse");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::create_dir_all(&muse).unwrap();
        let write = |codex_text: &str, muse_text: &str| {
            std::fs::write(codex.join("auth.json"), codex_text).unwrap();
            std::fs::write(muse.join("auth.json"), muse_text).unwrap();
        };
        write(
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"made-up-key"}"#,
            r#"{"schema_version":1,"providers":{"meta":{"api_key":"made-up-key"}}}"#,
        );
        let value = serde_json::json!({"apiKeyBilling": billed_by_api_key(data.path())});
        let shown = human_api_key_billing(&value);
        assert!(shown.contains("openai.codex") && shown.contains("meta.muse"));
        assert!(!value.to_string().contains("made-up-key"));
        write(
            r#"{"auth_mode":"chatgpt","tokens":{}}"#,
            r#"{"providers":{"meta":{"access_token":"made-up-token"}}}"#,
        );
        assert!(billed_by_api_key(data.path()).is_empty());
    }
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};

    type Res<T> = Result<T, WeftonError>;
    use wefton_feature_ports::{plugins as pl, projects as pr};

    struct Projects {
        fail: bool,
        invalid: bool,
    }
    fn unavailable<T>() -> Res<T> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unavailable".into(),
            details: Default::default(),
        })
    }
    impl pr::ProjectService for Projects {
        fn allocate_writer_worktree(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
        ) -> Res<pr::WorktreeRecord> {
            panic!("unexpected allocation")
        }
        fn undo_writer_worktree(&self, _: &pr::WorktreeRecord) -> Res<pr::WriterWorktreeUndo> {
            panic!("unexpected undo")
        }
        fn prepare_worker_git_copy(&self, _: &pr::WorkerGitCopyRequest) -> Res<pr::WorkerGitCopy> {
            panic!("unexpected copy")
        }
        fn hand_back_worker_git(
            &self,
            _: &pr::WorkerGitHandbackRequest,
        ) -> Res<wefton_contracts::platform_policy_records::GitMetadataAuthority> {
            panic!("unexpected handback")
        }
        fn release_worker_git_copy(
            &self,
            _: &pr::WorkerGitCopyReleaseRequest,
        ) -> Res<pr::WorkerGitCopyRelease> {
            panic!("unexpected release")
        }
        fn sync_worker_git(&self, _: &pr::WorkerGitSyncRequest) -> Res<pr::WorkerGitSyncResult> {
            panic!("unexpected sync")
        }

        fn projects(&self) -> Res<Vec<pr::ProjectRecord>> {
            Ok(vec![pr::ProjectRecord {
                id: "p1".into(),
                name: "P".into(),
                repo: None,
                policy: JsonValue::Null,
                created_at: std::time::UNIX_EPOCH,
            }])
        }
        fn worktrees(&self, _: &str) -> Res<Vec<pr::WorktreeRecord>> {
            unavailable()
        }
        fn select_environment(&self, _: &str) -> Res<pr::EnvironmentSelection> {
            unavailable()
        }
        fn set_sandbox(
            &self,
            _: &pr::SandboxSetRequest,
            _: Option<&mut pr::SandboxMutation>,
        ) -> Res<pr::ProjectSandbox> {
            panic!("unexpected sandbox mutation")
        }
        fn active_worktree_count(&self, _: &str) -> Res<usize> {
            Ok(3)
        }
        fn open_project(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<JsonValue>,
            _: &str,
        ) -> Res<pr::ProjectRecord> {
            panic!("unexpected project mutation")
        }
        fn get_project(&self, _: &str) -> Res<pr::ProjectRecord> {
            unavailable()
        }
        fn effective_project_limits(&self, id: &str) -> Res<JsonValue> {
            assert_eq!(id, "p1");
            if self.fail {
                unavailable()
            } else {
                Ok(JsonValue::Object(
                    [(
                        "retention".into(),
                        JsonValue::Object(
                            [(
                                "run_log_days".into(),
                                JsonValue::Number(JsonNumber::Signed(if self.invalid {
                                    0
                                } else {
                                    21
                                })),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ))
            }
        }
    }
    struct Plugins;
    impl pl::PluginService for Plugins {
        fn manifest_inventory(&self) -> Res<Vec<pl::ManifestEntry>> {
            Ok(vec![])
        }
        fn approve(&self, _: &str) -> Res<pl::ManifestEntry> {
            panic!("unexpected approval")
        }
        fn probe(&self, _: &str) -> Res<pl::ProbeReport> {
            panic!("unexpected probe")
        }
    }

    #[test]
    fn openings_and_left_out_folders_have_their_lines() {
        let value = serde_json::json!({
            "homeOpenings": [{"path": "/h/docs", "project": "p1", "by": "human:pat", "at": "2026-01-01T00:00:00Z"}],
            "homeLeftOut": [{"path": "/h/.npm", "agent": "agent_a"}],
        });
        let text = super::human_home(&value);
        assert!(
            text.contains("/h/docs (p1, human:pat 2026-01-01T00:00:00Z)"),
            "{text}"
        );
        assert!(text.contains("/h/.npm (agent_a)"), "{text}");
        assert!(super::human_home(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn status_json_carries_openings_and_left_out() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("home-openings.json"),
            r#"[{"path":"/h/docs","project":"p1","by":"human:pat","at":"t"}]"#,
        )
        .unwrap();
        let left = dir.path().join("home-left-out");
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("agent_a"), "/h/.npm\n").unwrap();
        let projects = Projects {
            fail: false,
            invalid: false,
        };
        let output = status(dir.path(), &projects, &Plugins).unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["homeOpenings"][0]["path"], "/h/docs");
        assert_eq!(value["homeLeftOut"][0]["agent"], "agent_a");
        assert_eq!(value["homeLeftOut"][0]["path"], "/h/.npm");
    }

    #[test]
    fn dg_size_a1_status_storage_and_old_fields() {
        let dir = tempfile::tempdir().unwrap();
        let projects = Projects {
            fail: false,
            invalid: false,
        };
        let actual = status(dir.path(), &projects, &Plugins).unwrap();
        let baseline = wefton_cli::cli_version_status::status_with_retention(
            dir.path(),
            &projects,
            &Plugins,
            &wefton_policy_rules::policy_limits::retention_limits_of,
            None,
        )
        .unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&actual).unwrap();
        let storage = value.as_object_mut().unwrap().remove("storage").unwrap();
        value.as_object_mut().unwrap().remove("resources").unwrap();
        value.as_object_mut().unwrap().remove("quota").unwrap();
        value.as_object_mut().unwrap().remove("desktop").unwrap();
        value.as_object_mut().unwrap().remove("codeIndex").unwrap();
        assert_eq!(
            value.as_object_mut().unwrap().remove("projectNetworks"),
            Some(serde_json::json!({"projects": {}, "truncated": false}))
        );
        let mods = value.as_object_mut().unwrap().remove("mods").unwrap();
        assert_eq!(mods["p1"]["id"], "builtin");
        assert_eq!(mods["p1"]["reviewMode"]["source"], "mod");
        assert_eq!(
            value,
            serde_json::from_str::<serde_json::Value>(&baseline).unwrap()
        );
        let names: Vec<_> = storage["stores"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "database",
                "audit",
                "worktrees",
                "review_copies",
                "check_tmp",
                "temp",
                "agent_state",
                "sandbox",
                "runtimes",
                "logs"
            ]
        );
        assert!(storage["volume"]["freePercent"].is_number());
        let missing = dir.path().join("missing");
        let output = status(&missing, &projects, &Plugins).unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(value["storage"]["volume"].is_null());
    }

    #[test]
    fn status_shows_resources_and_quota() {
        let dir = tempfile::tempdir().unwrap();
        let output = status_with_quota(
            dir.path(),
            &Projects {
                fail: false,
                invalid: false,
            },
            &Plugins,
            "one used 42% reset 1970-01-01T00:00:00.000Z",
            &super::super::host_resource_provider::provider(dir.path().to_path_buf()),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(value["resources"].as_str().unwrap().contains("disk "));
        assert!(
            !value["resources"]
                .as_str()
                .unwrap()
                .contains("disk unknown")
        );
        assert_eq!(
            value["quota"],
            "one used 42% reset 1970-01-01T00:00:00.000Z"
        );
    }

    #[test]
    fn status_carries_fixed_provider_figures_verbatim() {
        let fixed = "cpu 16 cores, load 1.2; ram 12034/32000 MB free; disk 210000 MB free";
        let provider: std::sync::Arc<dyn Fn() -> String + Send + Sync> =
            std::sync::Arc::new(move || fixed.to_string());
        let dir = tempfile::tempdir().unwrap();
        let output = status_with_quota(
            dir.path(),
            &Projects {
                fail: false,
                invalid: false,
            },
            &Plugins,
            "rt used 42% reset 1970-01-02T00:00:00.000Z",
            &provider,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["resources"].as_str().unwrap(), fixed);
        for figure in [
            "cpu 16 cores",
            "load 1.2",
            "ram 12034/32000 MB free",
            "disk 210000 MB free",
        ] {
            assert!(value["resources"].as_str().unwrap().contains(figure));
        }
    }

    #[test]
    fn status_resolves_stored_override_and_defaults() {
        let output = status(
            Path::new("/data"),
            &Projects {
                fail: false,
                invalid: false,
            },
            &Plugins,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["retention"]["p1"]["run_log_days"], 21);
        assert_eq!(value["retention"]["p1"]["temp_days"], 7);
    }

    #[test]
    fn status_propagates_project_owner_failure() {
        assert!(
            status(
                Path::new("/data"),
                &Projects {
                    fail: true,
                    invalid: false
                },
                &Plugins
            )
            .is_err()
        );
    }
    #[test]
    fn status_missing_key_uses_default() {
        let output = status(
            Path::new("/data"),
            &Projects {
                fail: false,
                invalid: false,
            },
            &Plugins,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["retention"]["p1"]["temp_days"], 7);
    }

    #[test]
    fn status_invalid_value_is_err() {
        let error = status(
            Path::new("/data"),
            &Projects {
                fail: false,
                invalid: true,
            },
            &Plugins,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn desktop_ready_after_install_overrides_recorded_missing_packages() {
        use wefton_isolation_backends::desktop_launch::{DesktopLaunch, SessionDisplay};
        for session_alive in [false, true] {
            let record = || SessionDisplay {
                decision: DesktopLaunch::Disabled,
                reason: "desktop_packages_missing".into(),
                session_alive,
            };
            let ready = desktop_status(record(), wefton_desktop::packages::readiness(&[]));
            assert_eq!(ready["display"], "ready");
            assert_eq!(
                ready["reason"],
                if session_alive {
                    "desktop_restart_session"
                } else {
                    "desktop_packages_present"
                }
            );
            let missing = desktop_status(record(), wefton_desktop::packages::readiness(&["xvfb"]));
            assert_eq!(missing["display"], "missing");
            assert_eq!(missing["missingPackages"][0], "xvfb");
        }
    }

    #[test]
    fn status_reports_a_recorded_session() {
        // A launch the host recorded (decision plus a live cgroup) shows
        // through status. The record lives in a scratch sessions root,
        // removed with it; the real root is never touched.
        let sessions = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let identity = data.to_str().unwrap().to_owned();
        let decision = wefton_isolation_backends::desktop_launch::DesktopDecision {
            plan: wefton_isolation_backends::desktop_launch::DesktopLaunch::Enabled,
            reason: "desktop_allowed",
        };
        wefton_isolation_backends::desktop_launch::write_session_record_in(
            sessions.path(),
            &identity,
            &decision,
            std::process::id(),
        )
        .unwrap();
        let output = status_with_quota_and_sessions_root(
            &data,
            &Projects {
                fail: false,
                invalid: false,
            },
            &Plugins,
            "unknown",
            &super::super::host_resource_provider::provider(data.clone()),
            Some(sessions.path()),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        if value["desktop"]["session_alive"] == true || !cfg!(target_os = "linux") {
            assert_eq!(value["desktop"]["display"], "allowed");
        } else {
            assert_eq!(value["desktop"]["display"], value["desktop"]["state"]);
        }
        assert_eq!(value["desktop"]["reason"], "desktop_allowed");
        assert!(value["desktop"]["session_alive"].is_boolean());
    }

    #[test]
    fn status_desktop_reads_only_the_host_record() {
        // A desktop variant plus a stale agent state file: the host must
        // not see a display (no launch recorded it) and must not repeat
        // anything the agent wrote.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("context.json"),
            r#"{"answers":{"variant":"desktop"}}"#,
        )
        .unwrap();
        let leaf = dir.path().join("agent-state").join("agent-a").join("codex");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::write(
            leaf.join("desktop-session.json"),
            serde_json::json!({
                "display": ":10",
                "display_number": 10,
                "xvfb_pid": 4000000001u64,
                "xvfb_start": 1u64,
                "cgroup": "/sys/fs/cgroup/wefton-test-nonexistent",
            })
            .to_string(),
        )
        .unwrap();
        let projects = Projects {
            fail: false,
            invalid: false,
        };
        let output = status(dir.path(), &projects, &Plugins).unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(
            value["desktop"]["display"],
            wefton_desktop::packages::readiness(&wefton_desktop::packages::missing_packages())["state"]
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(value["desktop"]["display"], "disabled");
        assert_eq!(value["desktop"]["reason"], "no_session_recorded");
        assert_eq!(value["desktop"]["session_alive"], false);
        assert!(value["desktop"].get("running").is_none());
        assert!(value["desktop"].get("agent_said").is_none());
        assert!(value["desktop"].get("enabled").is_none());
        assert!(value["desktop"].get("displays").is_none());
    }

    #[test]
    fn inject_leader_waiting_splices_the_array() {
        assert_eq!(
            inject_leader_waiting("{\"a\":1}", "[]"),
            "{\"leaderWaiting\":[],\"a\":1}"
        );
        assert_eq!(inject_leader_waiting("[]", "[]"), "[]");
    }

    #[test]
    fn human_leader_waiting_names_each_wait_or_none() {
        let value: serde_json::Value = serde_json::json!({"leaderWaiting": []});
        assert_eq!(human_leader_waiting(&value), "none / 無");
        let value: serde_json::Value = serde_json::json!({});
        assert_eq!(human_leader_waiting(&value), "none / 無");
        let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
        let value: serde_json::Value = serde_json::json!({"leaderWaiting": [{
            "project": "p1",
            "agent_id": "leader1",
            "oldest_seq": 7,
            "reason": token,
            "detail": "waiting for the user's own agent / 等待使用者自己的代理",
            "error": "message m1 waits / 訊息 m1 等待",
        }]});
        let line = human_leader_waiting(&value);
        for needle in [
            "p1",
            "leader1",
            token,
            "user's own agent",
            "使用者自己的代理",
        ] {
            assert!(line.contains(needle), "{line}");
        }
    }

    #[test]
    fn fourstart_human_status_shows_the_retry_time_and_machine_code() {
        let value = serde_json::json!({"leaderWaiting":[{
            "project":"p", "agent_id":"worker", "reason":"spawn_failed", "detail":"spawn failed",
            "error":"automatic retry at 2026-12-31T10:00:00Z (reason=retained_spawn_refused machine_code=launch_deadline stage=attach)"
        }]});
        let line = human_leader_waiting(&value);
        assert!(line.contains("automatic retry at 2026-12-31T10:00:00Z"));
        assert!(line.contains("machine_code=launch_deadline stage=attach"));
    }

    #[test]
    fn leader_waiting_json_lists_token_rows_per_project() {
        use wefton_state_ports::store::StoredRecord;
        use wefton_testkit::state::FakeStatePorts;
        let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
        let state = FakeStatePorts::new();
        let row = |id: &str, project: &str, agent: &str, seq: u64, reason: &str| StoredRecord {
            id: id.into(),
            version: 1,
            fields: [
                ("project_id".to_string(), JsonValue::String(project.into())),
                ("agent_id".to_string(), JsonValue::String(agent.into())),
                (
                    "oldest_seq".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(seq)),
                ),
                ("reason".to_string(), JsonValue::String(reason.into())),
            ]
            .into(),
        };
        state.store.seed(
            "runner-waiting",
            row("p1:leader1", "p1", "leader1", 7, token),
        );
        state.store.seed(
            "runner-waiting",
            row("p1:worker1", "p1", "worker1", 9, "next_round"),
        );
        let value: serde_json::Value =
            serde_json::from_str(&leader_waiting_json(&state, &["p1".to_string()])).unwrap();
        let waits = value.as_array().unwrap();
        // Every wait is listed, so a spawn failure cannot hide behind
        // the identity-only token (T8).
        assert_eq!(waits.len(), 2, "{value}");
        assert_eq!(waits[0]["project"], "p1");
        assert_eq!(waits[0]["agent_id"], "leader1");
        assert_eq!(waits[0]["oldest_seq"], 7);
        assert_eq!(waits[0]["reason"], token);
        assert_eq!(waits[1]["agent_id"], "worker1");
        assert_eq!(waits[1]["reason"], "next_round");
        for needle in ["user's own agent", "使用者自己的代理"] {
            assert!(
                waits[0]["detail"].as_str().unwrap().contains(needle),
                "{}",
                waits[0]["detail"]
            );
        }
        let value: serde_json::Value =
            serde_json::from_str(&leader_waiting_json(&state, &[])).unwrap();
        assert!(value.as_array().unwrap().is_empty());
    }

    #[test]
    fn inject_review_off_survives_a_failed_legacy_migration() {
        use wefton_state_ports::store::StoredRecord;
        use wefton_testkit::state::FakeStatePorts;
        let state = FakeStatePorts::new();
        // Legacy `limits.review.mode` plus a non-object `review`
        // section: the migration refuses the record, but the report
        // still reads it.
        let policy = JsonValue::Object(
            [
                ("review".to_string(), JsonValue::String("off".into())),
                (
                    "limits".to_string(),
                    JsonValue::Object(
                        [(
                            "review".to_string(),
                            JsonValue::Object(
                                [("mode".to_string(), JsonValue::String("off".into()))].into(),
                            ),
                        )]
                        .into(),
                    ),
                ),
            ]
            .into(),
        );
        state.store.seed(
            "projects",
            StoredRecord {
                id: "p1".into(),
                version: 1,
                fields: [("policy".to_string(), policy)].into(),
            },
        );
        let report = inject_review_off("{\"ok\":true}".into(), &state, &["p1".to_string()])
            .expect("a failed migration never fails the report");
        let report: serde_json::Value = serde_json::from_str(&report).unwrap();
        assert_eq!(report["reviewOff"], serde_json::json!(["p1"]));
    }

    #[test]
    fn inject_review_off_flags_every_reduced_diversity_alias() {
        use wefton_state_ports::store::StoredRecord;
        use wefton_testkit::state::FakeStatePorts;
        let state = FakeStatePorts::new();
        let seed = |id: &str, diversity: &str| {
            let policy = JsonValue::Object(
                [(
                    "limits".to_string(),
                    JsonValue::Object(
                        [(
                            "review".to_string(),
                            JsonValue::Object(
                                [("diversity".to_string(), JsonValue::String(diversity.into()))]
                                    .into(),
                            ),
                        )]
                        .into(),
                    ),
                )]
                .into(),
            );
            state.store.seed(
                "projects",
                StoredRecord {
                    id: id.into(),
                    version: 1,
                    fields: [("policy".to_string(), policy)].into(),
                },
            );
        };
        // `runtime`, `model` and `keep` are off's aliases: the vendor
        // does not matter, so each must flag the notice. `require`
        // keeps cross-vendor enforcement and stays silent.
        for (id, diversity) in [
            ("p-runtime", "runtime"),
            ("p-model", "model"),
            ("p-keep", "keep"),
            ("p-prefer", "prefer"),
            ("p-off", "off"),
        ] {
            seed(id, diversity);
        }
        seed("p-require", "require");
        let projects: Vec<String> = [
            "p-runtime",
            "p-model",
            "p-keep",
            "p-prefer",
            "p-off",
            "p-require",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        let report = inject_review_off("{\"ok\":true}".into(), &state, &projects).expect("report");
        let report: serde_json::Value = serde_json::from_str(&report).unwrap();
        let notices = report["policyNotices"].as_array().expect("notices arm");
        let texts: Vec<&str> = notices
            .iter()
            .map(|notice| notice.as_str().expect("text notice"))
            .collect();
        for (id, diversity) in [
            ("p-runtime", "runtime"),
            ("p-model", "model"),
            ("p-keep", "keep"),
            ("p-prefer", "prefer"),
            ("p-off", "off"),
        ] {
            let needle = format!("{id} review.diversity {diversity}");
            assert!(
                texts.iter().any(|text| text.contains(&needle)),
                "missing {needle} in {texts:?}"
            );
        }
        assert!(
            texts.iter().all(|text| !text.contains("p-require")),
            "full diversity stays silent: {texts:?}"
        );
    }

    #[test]
    fn policy_notices_show_waivers_and_name_their_fallback() {
        use wefton_state_ports::audit::{
            AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
            AuditVerifyOptions, SanitizedAuditEvent,
        };
        use wefton_state_ports::credentials::CredentialPort;
        use wefton_state_ports::filesystem::FilesystemPort;
        use wefton_state_ports::store::StoredRecord;
        use wefton_state_ports::store::{StatePorts, StorePort};
        use wefton_testkit::state::FakeStatePorts;
        struct SeededAudit(Vec<AuditRecord>);
        impl AuditPort for SeededAudit {
            fn read_tail(
                &self,
                limit: usize,
                _on_read: &mut dyn FnMut(u64),
            ) -> Result<Vec<AuditRecord>, WeftonError> {
                let mut records = self.0.clone();
                records.truncate(limit);
                Ok(records)
            }
            fn read_since(
                &self,
                _after_seq: u64,
                _on_read: &mut dyn FnMut(u64),
            ) -> Result<Vec<AuditRecord>, WeftonError> {
                Ok(Vec::new())
            }
            fn append(
                &self,
                _event: &SanitizedAuditEvent,
                _on_read: &mut dyn FnMut(u64),
            ) -> Result<AuditRecord, WeftonError> {
                Err(WeftonError {
                    code: ErrorCode::Unsupported,
                    message: "seeded audit is read-only".into(),
                    details: Default::default(),
                })
            }
            fn verify(
                &self,
                _options: &AuditVerifyOptions,
                _on_read: &mut dyn FnMut(u64),
            ) -> Result<AuditVerification, WeftonError> {
                Err(WeftonError {
                    code: ErrorCode::Unsupported,
                    message: "seeded audit is read-only".into(),
                    details: Default::default(),
                })
            }
            fn archive(
                &self,
                _request: &AuditArchiveRequest,
                _on_read: &mut dyn FnMut(u64),
            ) -> Result<AuditArchiveResult, WeftonError> {
                Err(WeftonError {
                    code: ErrorCode::Unsupported,
                    message: "seeded audit is read-only".into(),
                    details: Default::default(),
                })
            }
        }
        struct WithAudit<'a> {
            state: &'a FakeStatePorts,
            audit: SeededAudit,
        }
        impl StatePorts for WithAudit<'_> {
            fn store(&self) -> &dyn StorePort {
                self.state.store()
            }
            fn audit(&self) -> &dyn AuditPort {
                &self.audit
            }
            fn filesystem(&self) -> &dyn FilesystemPort {
                self.state.filesystem()
            }
            fn credentials(&self) -> &dyn CredentialPort {
                self.state.credentials()
            }
            fn project_store(&self, id: &str) -> Res<&dyn StorePort> {
                self.state.project_store(id)
            }
        }
        let text = |value: &str| JsonValue::String(value.into());
        let record = |seq: u64, action: &str, scope: JsonValue| AuditRecord {
            seq,
            ts: std::time::UNIX_EPOCH,
            actor: "leader:li".to_string(),
            action: action.into(),
            scope,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        };
        let scope = |task: Option<&str>| {
            let mut fields = [("projectId".to_string(), text("p1"))]
                .into_iter()
                .collect::<std::collections::BTreeMap<String, JsonValue>>();
            if let Some(task) = task {
                fields.insert("taskId".to_string(), text(task));
            }
            JsonValue::Object(fields)
        };
        let state = FakeStatePorts::new();
        // p1 runs the defaults: history still shows. p2 and p3 run
        // reduced review modes with no matching audit row: the
        // unavailable fallback names that instead of an actor.
        let seed_mode = |id: &str, mode: Option<&str>| {
            let mut review = std::collections::BTreeMap::new();
            if let Some(mode) = mode {
                review.insert("mode".to_string(), text(mode));
            }
            let policy = JsonValue::Object(
                [(
                    "limits".to_string(),
                    JsonValue::Object([("review".to_string(), JsonValue::Object(review))].into()),
                )]
                .into(),
            );
            state.store.seed(
                "projects",
                StoredRecord {
                    id: id.into(),
                    version: 1,
                    fields: [("policy".to_string(), policy)].into(),
                },
            );
        };
        seed_mode("p1", None);
        seed_mode("p2", Some("t3-only"));
        seed_mode("p3", Some("off"));
        let wrapped = WithAudit {
            state: &state,
            audit: SeededAudit(vec![
                record(1, "task.required_checks_waived", scope(Some("t1"))),
                record(2, "review.diversity_override", scope(None)),
                record(3, "task.close.waive", scope(Some("t2"))),
            ]),
        };
        let projects = ["p1", "p2", "p3"]
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        let report =
            inject_review_off("{\"ok\":true}".into(), &wrapped, &projects).expect("report");
        let report: serde_json::Value = serde_json::from_str(&report).unwrap();
        let notices = report["policyNotices"].as_array().expect("notices arm");
        let texts: Vec<&str> = notices
            .iter()
            .map(|notice| notice.as_str().expect("text notice"))
            .collect();
        for needle in [
            "p1 t1 checks waived / 豁免檢查",
            "p1 review diversity overridden / 覆寫跨廠商審查",
            "p1 t2 review waived / 豁免審查",
            "p2 review t3-only",
            "p3 review off",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "missing {needle} in {texts:?}"
            );
        }
        for needle in ["p2 review t3-only", "p3 review off"] {
            let notice = texts
                .iter()
                .find(|text| text.contains(needle))
                .expect("reduced notice");
            assert!(
                notice.contains("time and actor unavailable"),
                "reduced notice without audit names the fallback: {notice}"
            );
        }
    }

    #[test]
    fn leader_waiting_json_skips_projects_that_vanish() {
        use wefton_state_ports::audit::AuditPort;
        use wefton_state_ports::credentials::CredentialPort;
        use wefton_state_ports::filesystem::FilesystemPort;
        use wefton_state_ports::store::{StatePorts, StorePort};
        use wefton_testkit::state::FakeStatePorts;
        struct Vanishing<'a>(&'a FakeStatePorts);
        impl StatePorts for Vanishing<'_> {
            fn store(&self) -> &dyn StorePort {
                self.0.store()
            }
            fn audit(&self) -> &dyn AuditPort {
                self.0.audit()
            }
            fn filesystem(&self) -> &dyn FilesystemPort {
                self.0.filesystem()
            }
            fn credentials(&self) -> &dyn CredentialPort {
                self.0.credentials()
            }
            fn project_store(&self, id: &str) -> Res<&dyn StorePort> {
                if id == "gone" {
                    return Err(WeftonError {
                        code: ErrorCode::NotFound,
                        message: "project not found".into(),
                        details: Default::default(),
                    });
                }
                self.0.project_store(id)
            }
        }
        let state = FakeStatePorts::new();
        let wrapped = Vanishing(&state);
        let value: serde_json::Value = serde_json::from_str(&leader_waiting_json(
            &wrapped,
            &["gone".to_string(), "p1".to_string()],
        ))
        .unwrap();
        assert!(value.as_array().unwrap().is_empty());
    }

    #[test]
    fn status_never_mutates() {
        assert!(
            status(
                Path::new("/data"),
                &Projects {
                    fail: false,
                    invalid: false
                },
                &Plugins
            )
            .is_ok()
        );
    }
}

#[cfg(test)]
#[test]
fn status_sums_the_wrong_copies_of_the_audit_record() {
    use wefton_state_ports::store::StatePorts;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let wait = std::time::Duration::from_secs(10);
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: wait,
            max_cache_bytes: 1 << 20,
        }),
        open_audit_log(AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: wait,
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap()),
    );
    assert_eq!(inject_wrong_copies("{}", &state), "{}");
    let text = |value: &str| wefton_foundation::core_error::JsonValue::String(value.into());
    for (action, key, value) in [
        (
            "dispatch.apply_failed",
            "reason",
            "InvalidInput: dispatch task mismatch",
        ),
        // Not a copied value: these are not counted.
        (
            "dispatch.apply_failed",
            "reason",
            "Conflict: dispatch task project mismatch",
        ),
        (
            "dispatch.apply_failed",
            "reason",
            "Conflict: dispatch budget exhausted",
        ),
        ("review.verdict_correction", "cause", "wrong_task_id"),
        ("review.verdict_correction", "outcome", "queued"),
        ("review.verdict_correction", "outcome", "fixed"),
        (
            "worker.report_unregistered",
            "reason",
            "worker_report_task_mismatch",
        ),
        ("worker.report_unregistered", "reason", "worker_partial"),
    ] {
        let data =
            wefton_foundation::core_error::JsonValue::Object([(key.into(), text(value))].into());
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "agent:a1",
            action,
            &text("p1"),
            &text("turn"),
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        state.audit().append(&event, &mut |_| {}).unwrap();
    }
    let report: serde_json::Value =
        serde_json::from_str(&inject_wrong_copies("{\"a\":1}", &state)).unwrap();
    assert_eq!(
        report["wrongCopies"],
        serde_json::json!({"dispatchLine": 1, "reportTaskId": 1, "verdictLine": 1})
    );
    assert!(human_wrong_copies(&report).contains("dispatchLine"));
}
