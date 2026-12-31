use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const GUIDE: &[Flag] = &[DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "guide",
    rank: 45,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::Native,
    windows_listed: true,
    routes: &[
        RouteSpec::new("guide", GUIDE).positional("[<topic>]").about("print the first run or one situation / 顯示入門或情境指南"),
    ],
};
