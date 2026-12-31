use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{Flag, JSON};

pub const UPDATE: &[Flag] = &[
    Flag::switch("check"),
    JSON,
    Flag::optional("actor", "actor"),
];

pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "update",
    rank: 210,
    bound: true,
    words: &[""],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[RouteSpec::new("update", UPDATE)
        .about("check for or install the newest wefton release / 檢查或安裝最新版 wefton")],
};
