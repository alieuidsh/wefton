use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const SETTINGS_SHOW: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const SETTINGS_SET: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "settings",
    rank: 165,
    bound: true,
    words: &[
        "show",
        "set",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("settings show", SETTINGS_SHOW).about("list each setting, its value and source / 列出每項設定、目前值與來源"),
        RouteSpec::new("settings set", SETTINGS_SET).positional("<key> <value>").about("change one setting / 變更一項設定"),
    ],
};
