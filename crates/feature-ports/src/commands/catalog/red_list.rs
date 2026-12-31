use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const RED_LIST_ADD: &[Flag] = &[ACTOR, PROJECT, DATA_DIR, JSON];

pub const RED_LIST_LIST: &[Flag] = &[ACTOR, PROJECT, DATA_DIR, JSON];

pub const RED_LIST_REMOVE: &[Flag] = &[ACTOR, PROJECT, DATA_DIR, JSON];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "red-list",
    rank: 120,
    bound: true,
    words: &[
        "add",
        "list",
        "remove",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: false,
    routes: &[
        RouteSpec::new("red-list add", RED_LIST_ADD).positional("<path-or-glob>").about("add a path or glob to the machine-wide red list (host only; user red entry wins over user exception) / 新增路徑或萬用字元至全機紅名單（僅限主機；使用者紅名單項目優先於使用者例外）"),
        RouteSpec::new("red-list list", RED_LIST_LIST).about("list machine-wide red-list entries and exceptions (host only, all projects) / 列出全機紅名單項目與例外（僅限主機，涵蓋所有專案）"),
        RouteSpec::new("red-list remove", RED_LIST_REMOVE).positional("<path-or-glob>").about("remove a user-added red-list entry (host only) / 移除使用者新增的紅名單項目（僅限主機）"),
    ],
};
