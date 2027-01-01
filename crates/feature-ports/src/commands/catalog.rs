//! The command catalog: each file in catalog/ declares one group's routes, flags, help and Windows
//! routing; the installed route table, the help registry and the Windows group lists derive from it.
use super::flags::Flag;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsRoute {
    LinuxOnly,
    Native,
    NativeOnWindows,
    ProbeCheck,
    StateRoute,
    EffectFree,
}

#[derive(Clone, Copy)]
pub struct RouteSpec {
    pub route: &'static str,
    pub flags: &'static [Flag],
    other_platform_flags: Option<&'static [Flag]>,
    pub positional: Option<&'static str>,
    pub about: Option<&'static str>,
    pub windows_state: bool,
    /// Listed in the help on Windows only: elsewhere it has nothing to do.
    pub windows_only: bool,
}

impl RouteSpec {
    /// Compatibility options remain parseable without being offered as choices.
    pub fn visible_flags(&self, windows: bool) -> impl Iterator<Item = &'static Flag> {
        self.flags_for_windows(windows)
            .iter()
            .filter(|flag| self.route != "setup" || flag.name != "variant")
    }

    pub(crate) const fn new(route: &'static str, flags: &'static [Flag]) -> Self {
        Self {
            route,
            flags,
            other_platform_flags: None,
            positional: None,
            about: None,
            windows_state: false,
            windows_only: false,
        }
    }

    pub(crate) const fn windows_only(self) -> Self {
        Self {
            windows_only: true,
            ..self
        }
    }

    pub(crate) const fn with_windows_flags(mut self, flags: &'static [Flag]) -> Self {
        if cfg!(windows) {
            self.other_platform_flags = Some(self.flags);
            self.flags = flags;
        } else {
            self.other_platform_flags = Some(flags);
        }
        self
    }

    pub const fn flags_for_windows(&self, windows: bool) -> &'static [Flag] {
        match self.other_platform_flags {
            Some(flags) if windows != cfg!(windows) => flags,
            _ => self.flags,
        }
    }

    pub(crate) const fn windows_state(mut self) -> Self {
        self.windows_state = true;
        self
    }

    pub(crate) const fn positional(self, positional: &'static str) -> Self {
        Self {
            positional: Some(positional),
            ..self
        }
    }

    pub(crate) const fn about(self, about: &'static str) -> Self {
        Self {
            about: Some(about),
            ..self
        }
    }
}

pub struct GroupSpec {
    pub group: &'static str,
    /// Help order of the bound groups; equal ranks sort by name.
    pub rank: u16,
    pub bound: bool,
    pub words: &'static [&'static str],
    pub extra_usage: &'static [&'static str],
    pub windows: WindowsRoute,
    pub windows_listed: bool,
    pub routes: &'static [RouteSpec],
}

mod agent;
mod api_route;
mod backup;
mod batch;
mod browser;
mod context;
mod desktop;
mod dispatch;
mod doctor;
mod find;
mod guide;
mod home;
mod inbox;
mod index;
mod index_status;
mod leader;
mod library;
mod login;
mod maintenance;
mod mcp;
mod mcp_server;
mod message;
mod mod_group;
mod models;
mod optimize;
mod outline;
mod project;
mod promise;
mod red_list;
mod relations;
mod resource;
mod result;
mod review;
mod runner;
mod runtime;
mod runtime_hold;
mod sandbox;
mod scorecard;
mod search;
mod session;
mod settings;
mod setup;
mod skill;
mod status;
mod task;
mod uninstall;
mod update;
mod usage;
mod version;
mod wait;
mod web;

macro_rules! groups {
    ($($group:ident),* $(,)?) => {
        #[allow(unused_imports)]
        pub(crate) mod route_flags {
            $(pub use super::$group::*;)*
        }

        // Share the routes and flags across crates that enumerate this table.
        pub static GROUPS: &[&GroupSpec] = &[$(&$group::GROUP),*];
    };
}

groups! {
    agent,
    api_route,
    backup,
    batch,
    browser,
    context,
    desktop,
    dispatch,
    doctor,
    find,
    guide,
    home,
    inbox,
    index,
    index_status,
    leader,
    library,
    login,
    maintenance,
    mcp,
    mcp_server,
    message,
    mod_group,
    models,
    optimize,
    outline,
    project,
    promise,
    red_list,
    relations,
    resource,
    result,
    review,
    runner,
    runtime,
    runtime_hold,
    sandbox,
    scorecard,
    search,
    session,
    settings,
    setup,
    skill,
    status,
    task,
    uninstall,
    update,
    usage,
    version,
    wait,
    web,
}

pub fn group(name: &str) -> Option<&'static GroupSpec> {
    GROUPS.iter().copied().find(|spec| spec.group == name)
}

pub fn route(route: &str) -> Option<&'static RouteSpec> {
    GROUPS
        .iter()
        .flat_map(|spec| spec.routes)
        .find(|spec| spec.route == route)
}

pub fn bound_groups() -> Vec<&'static GroupSpec> {
    let mut groups: Vec<_> = GROUPS.iter().copied().filter(|spec| spec.bound).collect();
    groups.sort_by_key(|spec| (spec.rank, spec.group));
    groups
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
