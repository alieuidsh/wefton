use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

pub const UNINSTALL: &[Flag] = &[
    Flag::switch("yes"),
    Flag::optional("plan", "id"),
    DATA_DIR,
    JSON,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "uninstall",
    rank: 210,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("uninstall", UNINSTALL).about("preview removal of this program and its autostart files, keeping all data / 預覽移除此程式及其自動啟動檔案，保留所有資料"),
    ],
};
