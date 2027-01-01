//! A worker or reviewer whose sandbox lacks a tool its project uses is told so
//! with its turn, and the leader hears of it once: a turn that cannot build
//! must not find out by itself. Rust keeps its own wording; every other home
//! tool of the ONE table (`home_view::TOOL_ROWS`) is named with the folder to
//! open (`wefton home open <folder>`) when it exists on the host.
//! 沙箱缺少專案所用工具的工作者或審查者，回合開始就告知，並通知領導者一次。

use std::path::Path;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

fn field<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

/// A path in the key of a message, which takes neither slashes nor much length.
fn short_name(path: &Path) -> String {
    wefton_foundation::sha256_hex(path.as_os_str().as_encoded_bytes())[..16].to_owned()
}

/// What the agent is told, and what the leader is told to do.
fn texts(name: &str, reason: &str) -> (String, String) {
    (
        format!(
            "Seat {name}: this Rust project has no toolchain in your sandbox: cargo and rustc are not available ({reason}). Do not try to install one; report the checks as not run. / 席位 {name}：這個 Rust 專案的沙箱沒有工具鏈，cargo 與 rustc 無法使用（{reason}）。請勿自行安裝；請回報檢查未執行。"
        ),
        format!(
            "Seats of this project lack a Rust toolchain in their sandboxes ({reason}) and cannot build or test. As the user that runs wefton, run `rustup default stable`, then `wefton doctor`. / 此專案席位的沙箱沒有 Rust 工具鏈（{reason}），無法建置或測試。請以執行 wefton 的使用者執行 `rustup default stable`，再執行 `wefton doctor`。"
        ),
    )
}

/// First words of every check command in a project policy (`checks` and
/// `sandbox_checks`): what the project's checks run.
pub(crate) fn check_words_of_policy(policy: &JsonValue) -> Vec<String> {
    use wefton_isolation_backends::home_view::argv_first_words;
    let mut words = Vec::new();
    if let JsonValue::Object(policy) = policy {
        for table in ["checks", "sandbox_checks"] {
            if let Some(JsonValue::Object(checks)) = policy.get(table) {
                for definition in checks.values() {
                    if let JsonValue::Object(definition) = definition
                        && let Some(JsonValue::Array(argv)) = definition.get("argv")
                    {
                        let argv: Vec<String> = argv
                            .iter()
                            .filter_map(|word| match word {
                                JsonValue::String(word) => Some(word.clone()),
                                _ => None,
                            })
                            .collect();
                        words.extend(argv_first_words(&argv));
                    }
                }
            }
        }
    }
    words.sort();
    words.dedup();
    words
}

/// Why a left-out entry does not come in, in both languages.
fn left_reason(reason: &str) -> (&'static str, &'static str) {
    use wefton_isolation_backends::home_view::{LEFT_RED_LIST, LEFT_ROW_NOT_USED};
    if reason == LEFT_RED_LIST {
        ("its target is on the red list", "其目標在紅名單上")
    } else if reason == LEFT_ROW_NOT_USED {
        (
            "its tool folder is not used by this project",
            "其工具資料夾未被此專案使用",
        )
    } else {
        ("its target does not come in", "其目標無法進入")
    }
}

/// Why an installed row stays out, in both languages: a refused or too large
/// row says so, never "not installed".
fn row_reason(reason: &str) -> (&'static str, &'static str) {
    use wefton_isolation_backends::home_view::{ROW_NOT_CHECKED, ROW_RED_LISTED, ROW_TOO_LARGE};
    if reason == ROW_RED_LISTED {
        ("its row is refused by the red list", "其列被紅名單拒絕")
    } else if reason == ROW_TOO_LARGE {
        ("its row is too large to bring in", "其列太大，無法帶入")
    } else if reason == ROW_NOT_CHECKED {
        ("its row could not be checked", "其列無法檢查")
    } else {
        ("its row stays out", "其列未進入")
    }
}

/// A byte count in words: `3.0 GiB`, `512.0 MiB`, or `900 B`.
fn bytes_text(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// A too-large row in both languages: which folder is too large, how large,
/// the limit, and the command that raises it.
fn too_large_texts(too_large: &wefton_isolation_backends::home_view::TooLarge) -> (String, String) {
    use wefton_isolation_backends::home_view::{ROW_LIMIT_MB_ENV, STORE_LIMIT_MB_ENV};
    const MIB: u64 = 1024 * 1024;
    let folder = too_large.folder.display().to_string();
    let limit = bytes_text(too_large.limit);
    let mb = too_large.bytes.max(1).div_ceil(MIB);
    if too_large.store {
        // The row fits alone; with the other rows it passes the store-wide
        // limit. The size is the row's own measured sum.
        let size = bytes_text(too_large.bytes);
        return (
            format!(
                "its row is too large to bring in: `{folder}` ({size}) would pass the {limit} limit for all rows together; raise it with `{STORE_LIMIT_MB_ENV}={mb} wefton doctor`",
            ),
            format!(
                "其列太大，無法帶入：`{folder}`（{size}）會超過全部合計 {limit} 的限制；請以 `{STORE_LIMIT_MB_ENV}={mb} wefton doctor` 提高",
            ),
        );
    }
    // Past the entries bound the size is unknown, so it reads just over the
    // row limit: at least that large.
    let size = bytes_text(too_large.bytes.max(too_large.limit.saturating_add(1)));
    (
        format!(
            "its row is too large to bring in: `{folder}` holds {size}, over the {limit} row limit; raise it with `{ROW_LIMIT_MB_ENV}={mb} wefton doctor`",
        ),
        format!(
            "其列太大，無法帶入：`{folder}` 有 {size}，超過單列 {limit} 的限制；請以 `{ROW_LIMIT_MB_ENV}={mb} wefton doctor` 提高",
        ),
    )
}

/// What the agent is told about missing home tools, and what the leader is
/// told to do (open the folder that holds each tool, install it, or hear why
/// a left-out entry does not come in).
fn home_texts(
    project: &str,
    name: &str,
    missing: &[wefton_isolation_backends::home_view::MissingCommand],
) -> (String, String) {
    let commands: Vec<&str> = missing.iter().map(|tool| tool.command.as_str()).collect();
    let joined = commands.join(", ");
    let mut opens = Vec::new();
    let mut installs = Vec::new();
    let mut refused = Vec::new();
    for tool in missing {
        match (&tool.row, &tool.found) {
            (_, Some(folder)) => {
                let open =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["home", "open"])
                        .arg(folder.to_string_lossy())
                        .flag("project", project);
                opens.push((
                    format!("`{open}` for `{}`", tool.command),
                    format!("使用 `{open}` 開放 `{}`", tool.command),
                ));
            }
            (row, None) => {
                let item = |why: &str| match row {
                    Some(row) => format!("`{}` ({row}: {why})", tool.command),
                    None => format!("`{}` ({why})", tool.command),
                };
                match tool.left_out {
                    Some(reason) => {
                        let (en, zh) = left_reason(reason);
                        refused.push((item(en), item(zh)));
                    }
                    None => match tool.row_reason {
                        Some(reason) => {
                            // A too-large row names its folder, its size,
                            // the limit, and the command that raises it.
                            if reason == wefton_isolation_backends::home_view::ROW_TOO_LARGE
                                && let Some(too_large) = &tool.too_large
                            {
                                let (en, zh) = too_large_texts(too_large);
                                refused.push((item(&en), item(&zh)));
                            } else {
                                let (en, zh) = row_reason(reason);
                                refused.push((item(en), item(zh)));
                            }
                        }
                        None => {
                            let (en, zh) = if row.is_some() {
                                ("not installed", "未安裝")
                            } else {
                                ("not in the home tools table", "不在家目錄工具表內")
                            };
                            installs.push((item(en), item(zh)));
                        }
                    },
                }
            }
        }
    }
    let own = format!(
        "Seat {name}: your sandbox lacks these tools your project uses: {joined}. Do not try to install them; report the checks that need them as not run. / 席位 {name} 的沙箱缺少專案所用的這些工具：{joined}。請勿自行安裝；請回報需要它們的檢查未執行。"
    );
    let mut leader = format!(
        "Seats of this project lack {joined} in their sandboxes. / 此專案席位的沙箱缺少 {joined}。 "
    );
    let en = |items: &[(String, String)]| {
        items
            .iter()
            .map(|pair| pair.0.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    };
    let zh = |items: &[(String, String)]| {
        items
            .iter()
            .map(|pair| pair.1.as_str())
            .collect::<Vec<_>>()
            .join("；")
    };
    if !opens.is_empty() {
        leader.push_str(&format!(
            "Each exists on the host; open its folder read-only to the project's agents: {}. The agents then see it read-only and find its programs by name. / 每一項都在主機上；請以唯讀方式開放其資料夾給專案的代理：{}。代理之後會以唯讀方式看到它，並可依名稱使用其中的程式。",
            en(&opens),
            zh(&opens)
        ));
    }
    if !installs.is_empty() {
        leader.push_str(&format!(
            " Not on the host, install first: {}. Then `wefton doctor`. / 主機上沒有，請先安裝：{}，再執行 `wefton doctor`。",
            en(&installs),
            zh(&installs)
        ));
    }
    if !refused.is_empty() {
        leader.push_str(&format!(
            " On the host but not admitted: {}. / 在主機上但未獲准進入：{}。",
            en(&refused),
            zh(&refused)
        ));
    }
    (own, leader)
}

/// Before the turn of `agent`. A missing toolchain never stops the turn;
/// only an infrastructure failure (store or message errors) propagates.
pub(crate) fn before_turn(
    state: &dyn StatePorts,
    handles: &ServiceHandles,
    data_dir: &Path,
    project: &str,
    agent_id: &str,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    let Some(agent) = store.get("agents", agent_id)? else {
        return Ok(());
    };
    let role = field(&agent, "role");
    if !matches!(role, Some("worker" | "engineer" | "reviewer")) {
        return Ok(());
    }
    let project_record = state.store().get("projects", project).ok().flatten();
    // Review workspaces belong to requests, so reviewer seats usually have
    // no worktree. Their project's checks and tool requirements still apply.
    let reviewer_repo = project_record
        .as_ref()
        .filter(|_| role == Some("reviewer"))
        .and_then(|row| field(row, "repo"));
    let Some(folder) = field(&agent, "worktree").or(reviewer_repo).map(Path::new) else {
        return Ok(());
    };
    // What is hidden from agents: a runner drops the turn's own lines, so the leader hears it.
    if let Ok(found) = wefton_isolation_backends::project_view::hidden(folder)
        && let Some(list) =
            wefton_isolation_backends::project_view::notice_once(data_dir, project, &found)
    {
        wefton_foundation::eprintln_clean!("{list}");
        let key = format!(
            "hidden-from-agents:{project}:{}",
            wefton_foundation::sha256_hex::sha256_hex(list.as_bytes())
        );
        tell_leader(
            store,
            handles,
            project,
            agent_id,
            list,
            "hidden_from_agents",
            key,
        )?;
    }
    let is_rust = folder
        .join("Cargo.toml")
        .symlink_metadata()
        .is_ok_and(|info| info.is_file());
    let reason = is_rust
        .then(|| wefton_isolation_backends::linux_rust_toolchain::missing_reason(folder, data_dir))
        .flatten();
    let name = field(&agent, "name").unwrap_or(agent_id);
    // What the project's checks run: a check-only tool is missing from the
    // turn until the leader opens its folder.
    #[cfg(target_os = "linux")]
    let repo = project_record
        .as_ref()
        .and_then(|record| field(record, "repo").map(std::path::PathBuf::from));
    let check_words = project_record
        .as_ref()
        .and_then(|record| record.fields.get("policy"))
        .map(check_words_of_policy)
        .unwrap_or_default();
    let check_words: Vec<&str> = check_words.iter().map(String::as_str).collect();
    let opened =
        wefton_isolation_backends::home_openings::for_launch(data_dir, Some(project), &|task| {
            state
                .project_store(project)
                .ok()
                .and_then(|store| store.get("tasks", task).ok().flatten())
                .is_some_and(|row| {
                    matches!(row.fields.get("assignee"), Some(JsonValue::String(id)) if id == agent_id)
                })
        })
        .unwrap_or_default();
    let mut home_missing = std::env::home_dir()
        .map(|home| {
            wefton_isolation_backends::home_view::missing_commands(
                folder,
                &home,
                &check_words,
                &opened,
                data_dir,
            )
        })
        .unwrap_or_default();
    let refused = std::env::home_dir()
        .map(|home| {
            wefton_isolation_backends::home_view::refused_openings(&home, &opened, data_dir)
        })
        .unwrap_or_default();
    #[cfg(target_os = "linux")]
    let elsewhere: Vec<(String, String, String)> = {
        // A relative name counts from the project, not from the seat's worktree.
        let repo = repo.unwrap_or_else(|| folder.to_owned());
        let homes = crate::home_openings::homes().unwrap_or_default();
        crate::home_proposals::named_elsewhere(&repo, &homes, data_dir, &opened)
            .iter()
            .map(|named| {
                let (own, leader) = crate::home_openings::elsewhere_texts(&repo, named);
                let key = format!("opening-elsewhere:{project}:{}", short_name(&named.path));
                (own, leader, key)
            })
            .collect()
    };
    #[cfg(not(target_os = "linux"))]
    let elsewhere: Vec<(String, String, String)> = Vec::new();
    let left_out: Vec<(String, String, String)> = refused
        .iter()
        .map(|refused| {
            let (own, leader) = crate::home_openings::left_out_texts(project, refused);
            let key = format!(
                "opening-left-out:{project}:{}:{}",
                short_name(&refused.path),
                refused.closed.reason
            );
            (own, leader, key)
        })
        .chain(elsewhere)
        .collect();
    // A worker's CLI is mounted by the launcher, not supplied by a home
    // tools row. Reviewers have no such channel, so keep their diagnosis.
    if matches!(field(&agent, "role"), Some("worker" | "engineer")) {
        home_missing.retain(|tool| tool.command != "wefton");
    }
    // Rust alone keeps its own wording; anything else (with or without Rust)
    // is one combined notice so the leader hears it once per project and
    // change.
    let note: Option<(String, String, String)> = match (reason, home_missing.is_empty()) {
        (Some(reason), true) => {
            let (own, leader) = texts(name, reason);
            Some((own, leader, format!("toolchain-missing:{project}:{reason}")))
        }
        _ if home_missing.is_empty() && reason.is_none() => None,
        _ => {
            let mut parts = Vec::new();
            let mut leader_parts = Vec::new();
            if let Some(reason) = reason {
                let (own, leader) = texts(name, reason);
                parts.push(own);
                leader_parts.push(leader);
            }
            if !home_missing.is_empty() {
                let (own, leader) = home_texts(project, name, &home_missing);
                parts.push(own);
                leader_parts.push(leader);
            }
            let mut key = format!("home-tools-missing:{project}");
            if let Some(reason) = reason {
                key.push_str(&format!(":rust-{reason}"));
            }
            for tool in &home_missing {
                key.push_str(&format!(":{}", tool.command));
            }
            Some((parts.join("\n"), leader_parts.join("\n"), key))
        }
    };
    let notes: Vec<_> = note.into_iter().chain(left_out).collect();
    let said = (!notes.is_empty()).then(|| {
        let own: Vec<&str> = notes.iter().map(|(own, _, _)| own.as_str()).collect();
        own.join("\n")
    });
    if field(&agent, "toolsMissing").map(str::to_owned) != said {
        store.update("agents", agent_id, None, &mut |record| {
            match &said {
                Some(text) => {
                    record
                        .fields
                        .insert("toolsMissing".into(), JsonValue::String(text.clone()));
                }
                None => {
                    record.fields.remove("toolsMissing");
                }
            }
            Ok(Some(record.clone()))
        })?;
    }
    if notes.is_empty() {
        return Ok(());
    }
    for (_, leader_text, key) in notes {
        let kind = if key.starts_with("toolchain-missing:") {
            "toolchain_missing"
        } else if key.starts_with("opening-left-out:") {
            "opening_left_out"
        } else if key.starts_with("opening-elsewhere:") {
            "opening_elsewhere"
        } else {
            "home_tools_missing"
        };
        tell_leader(store, handles, project, agent_id, leader_text, kind, key)?;
    }
    Ok(())
}

/// One message to the leader seat from the seat it is about.
fn tell_leader(
    store: &dyn wefton_state_ports::store::StorePort,
    handles: &ServiceHandles,
    project: &str,
    agent_id: &str,
    leader_text: String,
    kind: &str,
    key: String,
) -> Result<(), WeftonError> {
    let Some(leader) = store
        .list("agents", &|row| field(row, "role") == Some("leader"))?
        .into_iter()
        .find(|row| field(row, "status") != Some("RETIRED"))
    else {
        return Ok(());
    };
    let BoundService::Messages(messages) = bound_service(handles, ServiceSlot::Messages)? else {
        return Ok(());
    };
    wefton_feature_ports::notice_policy::send_notice(
        messages.as_ref(),
        store,
        EnvelopeInput {
            project_id: project.into(),
            from: agent_id.into(),
            to: leader.id,
            message_type: MessageType::Info,
            body: [
                ("text".to_owned(), JsonValue::String(leader_text)),
                ("kind".to_owned(), JsonValue::String(kind.into())),
            ]
            .into(),
            idempotency_key: key,
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            message_id: None,
            context_policy: None,
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_is_told_not_to_install_and_the_leader_gets_a_command() {
        let (own, leader) = texts("eng", "no_default_toolchain");
        assert!(own.contains("not available") && own.contains("沒有工具鏈"));
        assert!(leader.contains("rustup default stable") && leader.contains("wefton doctor"));
    }

    #[test]
    fn leader_gets_each_tool_instruction_once_in_each_language() {
        use wefton_isolation_backends::home_view::{MissingCommand, ROW_NOT_CHECKED};
        let tool = |command: &str| MissingCommand {
            command: command.into(),
            row: None,
            found: None,
            left_out: None,
            row_reason: None,
            too_large: None,
        };
        let (_, leader) = home_texts(
            "p",
            "web",
            &[
                MissingCommand {
                    found: Some("/opt/node".into()),
                    ..tool("node")
                },
                MissingCommand {
                    row: Some("java"),
                    ..tool("java")
                },
                tool("other"),
                MissingCommand {
                    row_reason: Some(ROW_NOT_CHECKED),
                    ..tool("go")
                },
            ],
        );
        for phrase in [
            " for `node`",
            "開放 `node`",
            "not installed",
            "未安裝",
            "not in the home tools table",
            "不在家目錄工具表內",
            "could not be checked",
            "其列無法檢查",
        ] {
            assert_eq!(leader.matches(phrase).count(), 1, "{phrase}: {leader}");
        }
    }

    #[test]
    fn a_refused_or_too_large_row_says_so_never_not_installed() {
        use wefton_isolation_backends::home_view::{
            MissingCommand, ROW_NOT_CHECKED, ROW_RED_LISTED, ROW_TOO_LARGE,
        };
        for (reason, en, zh) in [
            (ROW_RED_LISTED, "refused by the red list", "被紅名單拒絕"),
            (ROW_TOO_LARGE, "too large to bring in", "太大"),
            (ROW_NOT_CHECKED, "could not be checked", "無法檢查"),
        ] {
            let tool = MissingCommand {
                command: "node".into(),
                row: Some("nvm"),
                found: None,
                left_out: None,
                row_reason: Some(reason),
                too_large: None,
            };
            let (own, leader) = home_texts("project-id", "web", &[tool]);
            assert!(own.contains("node"), "{reason}: {own}");
            assert!(
                leader.contains(en) && leader.contains(zh),
                "{reason}: {leader}"
            );
            assert!(!leader.contains("not installed"), "{reason}: {leader}");
        }
    }

    #[test]
    fn a_too_large_row_names_its_folder_size_limit_and_raising_command() {
        use wefton_isolation_backends::home_view::{MissingCommand, ROW_TOO_LARGE, TooLarge};
        let tool = MissingCommand {
            command: "mvn".into(),
            row: Some("java"),
            found: None,
            left_out: None,
            row_reason: Some(ROW_TOO_LARGE),
            too_large: Some(TooLarge {
                folder: "/home/u/.m2/repository".into(),
                bytes: 3 * 1024 * 1024 * 1024,
                limit: 512 * 1024 * 1024,
                store: false,
            }),
        };
        let (_, leader) = home_texts("project-id", "web", &[tool]);
        for part in [
            "/home/u/.m2/repository",
            "3.0 GiB",
            "512.0 MiB",
            "WEFTON_HOME_TOOLS_MAX_ROW_MB=3072 wefton doctor",
            "單列",
            "提高",
        ] {
            assert!(leader.contains(part), "{part}: {leader}");
        }
        assert!(!leader.contains("not installed"), "{leader}");
    }

    /// Told once for the opening and its reason, not once for each turn; the
    /// agent reads it at every turn as long as it holds.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_opening_left_out_is_told_to_the_leader_once() {
        use wefton_feature_ports::compose::{
            ServiceGraphProfile, service_graph_with_profile, service_handles,
        };
        use wefton_state_ports::store::InsertRecord;
        const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (data, seat, pipe) = (root.join("data"), root.join("seat"), root.join("pipe"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&seat).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: data.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let handles = std::sync::Arc::new(service_handles(&graph));
        let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
        let state = state.state.as_ref();
        let record = |id: &str, fields: &[(&str, &str)]| InsertRecord {
            id: id.into(),
            fields: fields
                .iter()
                .map(|(name, value)| ((*name).into(), JsonValue::String((*value).into())))
                .collect(),
        };
        let repo = [("repo", seat.to_str().unwrap())];
        state
            .store()
            .insert("projects", &record(PROJECT, &repo))
            .unwrap();
        let store = state.project_store(PROJECT).unwrap();
        for (id, role) in [("lead", "leader"), ("eng", "worker")] {
            let fields = [
                ("role", role),
                ("name", id),
                ("worktree", repo[0].1),
                ("projectId", PROJECT),
                ("status", "IDLE"),
                ("runtimePluginId", "openai.codex"),
                ("createdAt", "2026-01-01T00:00:00.000Z"),
                ("updatedAt", "2026-01-01T00:00:00.000Z"),
            ];
            let mut agent = record(id, &fields);
            let chosen =
                ["model", "effort"].map(|name| (name.into(), JsonValue::String("explicit".into())));
            let chosen = JsonValue::Object(chosen.into());
            agent.fields.insert("modelSelection".into(), chosen);
            store.insert("agents", &agent).unwrap();
        }
        let opening = wefton_isolation_backends::home_openings::Opening {
            project: PROJECT.into(),
            task: None,
            path: pipe.clone(),
            by: "human:test".into(),
            at: String::new(),
        };
        crate::home_openings::write(&data, &[opening]).unwrap();
        for _ in 0..2 {
            crate::n01_session_command::with_services(&context, Some(PROJECT), |set, handles| {
                let (state, _) = crate::n01_session_command::inputs_of(set)?;
                before_turn(state.state.as_ref(), handles, &data, PROJECT, "eng")
            })
            .unwrap();
        }
        let told = store.list("messages", &|_| true).unwrap();
        let about: Vec<String> = told.iter().map(|row| format!("{:?}", row.fields)).collect();
        let about: Vec<_> = about.iter().filter(|text| text.contains("pipe")).collect();
        assert_eq!(about.len(), 1, "{about:?}");
        assert!(about[0].contains("wefton home close"), "{about:?}");
        let agent = store.get("agents", "eng").unwrap().unwrap();
        let own = field(&agent, "toolsMissing").unwrap();
        assert!(own.contains(pipe.to_str().unwrap()), "{own}");
    }
}
