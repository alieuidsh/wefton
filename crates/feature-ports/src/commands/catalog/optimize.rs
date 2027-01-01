use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const OPTIMIZE: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("unit", "code|spec"),
    Flag::optional_path("file"),
    JSON,
    DATA_DIR,
];

pub const OPTIMIZE_REPORT: &[Flag] = &[
    PROJECT,
    Flag::optional("by", "model|effort|vendor|role|pack"),
    Flag::optional("since", "date"),
    JSON,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "optimize",
    rank: 190,
    bound: true,
    words: &[
        "",
        "report",
    ],
    extra_usage: &[],
    windows: WindowsRoute::Native,
    windows_listed: true,
    routes: &[
        RouteSpec::new("optimize", OPTIMIZE).positional("<configure|status|stats|stop|resume|release>").about("configure, status, review stats, stop, resume or release (experimental) / 設定、狀態、審查統計、停止、繼續或解除暫停（實驗中）"),
        RouteSpec::new("optimize report", OPTIMIZE_REPORT).about("compare task outcomes by tier / 按任務等級比較成果"),
    ],
};
