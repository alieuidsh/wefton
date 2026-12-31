use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const PROMISE_ADD: &[Flag] = &[
    Flag::required("due", "when"),
    Flag::optional("task", "id"),
    Flag::optional("request-id", "id"),
    PROJECT,
    ACTOR,
    DATA_DIR,
    JSON,
];
pub const PROMISE_LIST: &[Flag] = &[
    Flag::optional("after", "id"),
    PROJECT,
    ACTOR,
    DATA_DIR,
    JSON,
];
pub const PROMISE_DONE: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, JSON];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "promise",
    rank: 255,
    bound: true,
    words: &["add", "list", "done"],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: true,
    routes: &[
        RouteSpec::new("promise add", PROMISE_ADD).positional("<text>").about("record a promise with a due time / 記錄有到期時間的承諾"),
        RouteSpec::new("promise list", PROMISE_LIST).about("list the project's promises / 列出專案的承諾"),
        RouteSpec::new("promise done", PROMISE_DONE).positional("<id>").about("mark a promise done / 將承諾標記為已完成"),
    ],
};
