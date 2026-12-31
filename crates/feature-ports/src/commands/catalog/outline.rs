use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::AGENT_OUTLINE;

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "outline",
    rank: 310,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("outline", AGENT_OUTLINE).positional("<path> [...]").about("line ranges and signatures for 1-5 files / 列出 1 至 5 個檔案的行號範圍與簽名"),
    ],
};
