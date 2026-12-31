use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, PROJECT};

pub const WEB_FETCH: &[Flag] = &[
    Flag::optional("max-bytes", "n"),
    Flag::switch("raw"),
    Flag::switch("json"),
    PROJECT,
    ACTOR,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "web",
    rank: 330,
    bound: true,
    words: &[
        "fetch",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("web fetch", WEB_FETCH).positional("<url>"),
    ],
};
