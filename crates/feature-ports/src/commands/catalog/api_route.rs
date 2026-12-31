use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const API_ROUTE_SET: &[Flag] = &[
    Flag::required("provider", "id"),
    Flag::optional("model", "id"),
    Flag::optional("base-url", "url"),
    ACTOR,
    JSON,
    DATA_DIR,
];

pub const API_ROUTE_LIST: &[Flag] = &[JSON, ACTOR, DATA_DIR];

pub const API_ROUTE_CHECK: &[Flag] = &[
    Flag::required("provider", "id"),
    PROJECT,
    ACTOR,
    JSON,
    DATA_DIR,
];

pub const API_ROUTE_REMOVE: &[Flag] = &[
    Flag::required("provider", "id"),
    PROJECT,
    ACTOR,
    JSON,
    DATA_DIR,
];

pub const API_ROUTE_ROUTE_ADD: &[Flag] = &[
    Flag::required("route", "name"),
    Flag::required("provider", "id"),
    Flag::optional("model", "id"),
    Flag::optional("position", "n"),
    Flag::optional("api", "form"),
    PROJECT,
    ACTOR,
    JSON,
    DATA_DIR,
];

pub const API_ROUTE_ROUTE_REMOVE: &[Flag] = &[
    Flag::required("route", "name"),
    Flag::required("provider", "id"),
    Flag::optional("model", "id"),
    PROJECT,
    ACTOR,
    JSON,
    DATA_DIR,
];

pub const API_ROUTE_ROUTE_ORDER: &[Flag] = &[
    Flag::required("route", "name"),
    Flag::required("provider", "id"),
    Flag::optional("model", "id"),
    Flag::required("position", "n"),
    PROJECT,
    ACTOR,
    JSON,
    DATA_DIR,
];

pub const API_ROUTE_ROUTE_LIMITS: &[Flag] = &[
    Flag::required("route", "name"),
    Flag::optional("turn-tokens", "count|off"),
    Flag::optional("day-tokens", "count|off"),
    PROJECT,
    ACTOR,
    JSON,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "api-route",
    rank: 300,
    bound: true,
    words: &[
        "set",
        "list",
        "check",
        "remove",
        "route-add",
        "route-remove",
        "route-order",
        "route-limits",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("api-route set", API_ROUTE_SET).about("store an API key and model route / 儲存 API 金鑰與模型路由"),
        RouteSpec::new("api-route list", API_ROUTE_LIST).about("list routes, never keys / 列出路由，不含金鑰"),
        RouteSpec::new("api-route check", API_ROUTE_CHECK).about("try the key with one to three small requests / 以一到三個小型請求檢查金鑰"),
        RouteSpec::new("api-route remove", API_ROUTE_REMOVE).about("remove a route and its key / 移除路由與金鑰"),
        RouteSpec::new("api-route route-add", API_ROUTE_ROUTE_ADD).about("add a provider entry to a route / 新增供應商項目到路由"),
        RouteSpec::new("api-route route-remove", API_ROUTE_ROUTE_REMOVE).about("remove a provider entry from a route / 從路由移除供應商項目"),
        RouteSpec::new("api-route route-order", API_ROUTE_ROUTE_ORDER).about("move a route entry to a new position / 移動路由項目的順序"),
        RouteSpec::new("api-route route-limits", API_ROUTE_ROUTE_LIMITS).about("show or set a route's token limits / 顯示或設定路由的用量上限"),
    ],
};
