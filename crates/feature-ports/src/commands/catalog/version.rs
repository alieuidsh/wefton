use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::Flag;

pub const VERSION: &[Flag] = &[Flag::switch("json")];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "version",
    rank: 0,
    bound: false,
    words: &[],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("version", VERSION),
    ],
};
