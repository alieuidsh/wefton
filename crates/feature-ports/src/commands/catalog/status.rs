use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

pub const STATUS: &[Flag] = &[JSON, Flag::switch("human"), DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "status",
    rank: 240,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::StateRoute,
    windows_listed: true,
    routes: &[
        RouteSpec::new("status", STATUS).about("show data directory, project and plugin status / 顯示資料目錄、專案與外掛狀態"),
    ],
};
