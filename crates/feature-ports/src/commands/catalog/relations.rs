use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::AGENT_RELATIONS;

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "relations",
    rank: 300,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("relations", AGENT_RELATIONS).positional("<symbol>").about("callers, callees, references or impact for one symbol / 查詢單一符號的呼叫關係與影響"),
    ],
};
