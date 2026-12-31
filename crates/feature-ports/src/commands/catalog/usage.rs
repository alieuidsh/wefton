use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const USAGE: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::optional("runtime", "id"),
    Flag::optional("lang", "language"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const USAGE_REPORT: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::optional("from", "time"),
    Flag::optional("to", "time"),
    Flag::optional("group-by", "group-by"),
    Flag::optional("agent", "id"),
    Flag::optional("task", "id"),
    Flag::optional("run", "run"),
    Flag::optional("runtime", "id"),
    Flag::optional("model", "model"),
    Flag::optional("cost-basis", "cost-basis"),
    Flag::optional("offset", "count"),
    Flag::optional("limit", "count"),
    Flag::switch("json"),
    Flag::switch("strict"),
    DATA_DIR,
];

pub const USAGE_ALERTS: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::switch("json"),
    Flag::switch("strict"),
    DATA_DIR,
];

pub const USAGE_STATUS: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("zone", "zone"),
    Flag::switch("json"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "usage",
    rank: 260,
    bound: true,
    words: &[
        "",
        "status",
        "report",
        "alerts",
    ],
    extra_usage: &[],
    windows: WindowsRoute::EffectFree,
    windows_listed: true,
    routes: &[
        RouteSpec::new("usage", USAGE),
        RouteSpec::new("usage alerts", USAGE_ALERTS),
        RouteSpec::new("usage report", USAGE_REPORT),
        RouteSpec::new("usage status", USAGE_STATUS).about("show usage status / 顯示用量狀態"),
    ],
};
