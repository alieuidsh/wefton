//! The installed command table: one entry per command group, one file per group.
//! `n01_commands::handlers()` and `installed_command_handlers` are projections of
//! `table()` for the build target; a row that changes one group edits only that
//! group's files.
use wefton_cli::command_registry::OutputHandler;

pub(crate) mod agent;
pub(crate) mod agent_tools;
pub(crate) mod api_route;
pub(crate) mod backup;
pub(crate) mod browser;
#[cfg(target_os = "linux")]
pub(crate) use browser::run_in_sandbox as run_browser_in_sandbox;
pub(crate) mod context;
pub mod desktop;
pub(crate) mod dispatch;
pub(crate) mod doctor;
pub(crate) mod find_tools;
pub(crate) mod guide;
pub(crate) mod home;
pub(crate) mod inbox;
pub(crate) mod leader;
pub(crate) mod library;
pub(crate) mod login;
pub(crate) mod maintenance;
pub(crate) mod mcp;
mod mcp_server;
pub(crate) mod message;
pub(crate) mod mod_command;
pub(crate) mod models;
pub(crate) mod project;
mod promise;
pub(crate) mod red_list;
pub(crate) mod resource;
pub(crate) mod result;
pub(crate) mod review;
pub(crate) mod runner;
pub(crate) mod runtime_community;
pub(crate) mod runtime_hold;
pub(crate) mod sandbox;
pub(crate) mod scorecard;
pub(crate) mod session;
pub(crate) mod settings;
pub(crate) mod setup;
pub(crate) mod skill;
pub(crate) mod status;
pub(crate) mod task;
pub(crate) mod uninstall;
pub(crate) mod update;
pub(crate) mod usage;
pub(crate) mod wait;
pub(crate) mod web;

/// How a group stands on Windows today (data for the parity check; dispatch never reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsState {
    /// Every subcommand Linux serves is served natively on Windows.
    Native,
    /// Linux serves the group; on Windows it is unregistered or (partly) refused with this reason.
    Pending(&'static str),
    /// Reserved group, offered on no platform yet.
    NotOffered,
}

/// One command group: its Linux handler, its handler on every other target, and its Windows state.
#[derive(Clone, Copy)]
pub struct GroupEntry {
    pub group: &'static str,
    pub linux: Option<OutputHandler>,
    pub windows: Option<OutputHandler>,
    pub windows_state: WindowsState,
}

/// Every command group, in the order the handler lists have always used.
pub fn table() -> Vec<GroupEntry> {
    let [code_find, code_index] = find_tools::entries();
    let [agent_search, agent_relations, agent_outline, agent_status] = agent_tools::entries();
    vec![
        backup::entry(),
        task::entry(),
        wait::entry(),
        message::entry(),
        mod_command::entry(),
        resource::entry(),
        result::entry(),
        agent::entry(),
        dispatch::entry(),
        doctor::entry(),
        code_find,
        code_index,
        guide::entry(),
        mcp::entry(),
        desktop::entry(),
        leader::entry(),
        context::entry(),
        library::entry(),
        login::entry(),
        maintenance::entry(),
        project::entry(),
        promise::entry(),
        red_list::entry(),
        home::entry(),
        review::entry(),
        runner::entry(),
        runtime_community::entry(),
        runtime_hold::entry(),
        usage::entry(),
        sandbox::entry(),
        GroupEntry {
            group: "optimize",
            linux: Some(crate::optimizer::command),
            windows: Some(crate::optimizer::command),
            windows_state: WindowsState::Native,
        },
        scorecard::entry(),
        session::entry(),
        skill::entry(),
        mcp_server::entry(),
        setup::entry(),
        status::entry(),
        inbox::entry(),
        agent_search,
        agent_relations,
        agent_outline,
        agent_status,
        uninstall::entry(),
        update::entry(),
        settings::entry(),
        models::entry(),
        web::entry(),
        browser::entry(),
        api_route::entry(),
    ]
}

/// Groups served outside `n01_commands::handlers()`.
const OUTSIDE_N01: &[&str] = &["backup", "task", "wait", "message", "resource", "result"];

fn target_handler(entry: &GroupEntry) -> Option<OutputHandler> {
    if cfg!(target_os = "linux") {
        entry.linux
    } else {
        entry.windows
    }
}

/// The handlers of `n01_commands::handlers()` for the build target.
pub(crate) fn n01_handlers() -> Vec<(&'static str, OutputHandler)> {
    table()
        .iter()
        .filter(|entry| !OUTSIDE_N01.contains(&entry.group))
        .filter_map(|entry| target_handler(entry).map(|handler| (entry.group, handler)))
        .collect()
}

/// The installed handler list for the build target; `backup` and `task` come from the binary.
pub(crate) fn installed(
    backup: OutputHandler,
    task: OutputHandler,
) -> Vec<(&'static str, OutputHandler)> {
    table()
        .iter()
        .filter_map(|entry| match entry.group {
            "backup" => Some(("backup", backup)),
            "task" => Some(("task", task)),
            _ => target_handler(entry).map(|handler| (entry.group, handler)),
        })
        .collect()
}
