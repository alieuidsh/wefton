use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::AGENT_STATUS;

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "index-status",
    rank: 320,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("index-status", AGENT_STATUS).about("index and library status in one read / 一次讀取索引與知識庫狀態"),
    ],
};
