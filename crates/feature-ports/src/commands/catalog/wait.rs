use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const WAIT: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("agent", "id"),
    Flag::optional("for", "for"),
    Flag::optional("since", "cursor"),
    Flag::optional("timeout", "seconds"),
    Flag::optional("timeout-min", "minutes"),
    Flag::switch("json"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "wait",
    rank: 270,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("wait", WAIT).about("wait for events by cursor and print the next cursor / 依游標等待事件並列印下一個游標"),
    ],
};
