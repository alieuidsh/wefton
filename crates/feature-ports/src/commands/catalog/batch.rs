use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

pub const BATCH: &[Flag] = &[
    Flag::optional_path("file"),
    Flag::switch("best-effort"),
    Flag::optional("request-id", "id"),
    JSON,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "batch",
    rank: 0,
    bound: false,
    words: &[],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: false,
    routes: &[
        RouteSpec::new("batch", BATCH).positional("[-]").about("run commands or JSON Lines in order from stdin (-) or a file / 依序執行標準輸入（-）或檔案中的指令或 JSON Lines"),
    ],
};
