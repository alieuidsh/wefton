use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::AGENT_SEARCH;

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "search",
    rank: 290,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("search", AGENT_SEARCH).positional("<query>").about("search code and documents with labelled sections / 以標示區段搜尋程式碼與文件"),
    ],
};
