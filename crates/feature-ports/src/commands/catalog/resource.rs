use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::Flag;

pub const RESOURCE_REQUIRE: &[Flag] = &[Flag::optional("action", "action")];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "resource",
    rank: 130,
    bound: true,
    words: &[
        "require",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("resource require", RESOURCE_REQUIRE).positional("windows-build").about("Windows build requests are unavailable in the standard release. / 標準版無法要求 Windows 建置。"),
    ],
};
