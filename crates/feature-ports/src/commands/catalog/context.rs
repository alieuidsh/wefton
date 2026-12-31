use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

pub const CONTEXT_SHOW: &[Flag] = &[
    Flag::optional("agent", "id"),
    Flag::optional("task", "id"),
    Flag::optional("context", "policy"),
    Flag::optional("role", "role"),
    Flag::switch("memory"),
    Flag::optional("offset", "bytes"),
    Flag::optional("max-bytes", "bytes"),
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const CONTEXT_SET: &[Flag] = &[
    Flag::optional("agent", "id"),
    Flag::optional("context", "policy"),
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    JSON,
    DATA_DIR,
];

pub const CONTEXT_CLEAR: &[Flag] = &[
    Flag::optional("agent", "id"),
    Flag::optional("project", "id"),
    JSON,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "context",
    rank: 30,
    bound: true,
    words: &[
        "set",
        "show",
        "clear",
    ],
    extra_usage: &[],
    windows: WindowsRoute::Native,
    windows_listed: true,
    routes: &[
        RouteSpec::new("context clear", CONTEXT_CLEAR),
        RouteSpec::new("context set", CONTEXT_SET),
        RouteSpec::new("context show", CONTEXT_SHOW),
    ],
};
