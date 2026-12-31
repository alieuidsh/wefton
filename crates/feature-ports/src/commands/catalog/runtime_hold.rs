use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const RUNTIME_HOLD_CLEAR: &[Flag] = &[
    Flag::required("actor", "actor"),
    Flag::required("pool", "id"),
    Flag::optional("group", "id"),
    Flag::optional("project", "id"),
    Flag::optional("for", "time"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "runtime-hold",
    rank: 160,
    bound: true,
    words: &[
        "clear",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: true,
    routes: &[
        RouteSpec::new("runtime-hold clear", RUNTIME_HOLD_CLEAR).about("clear a runtime pool hold; --project lifts pacing for it / 清除執行環境資源池暫停；--project 解除該專案的配速暫停"),
    ],
};
