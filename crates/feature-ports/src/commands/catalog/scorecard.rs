use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, PROJECT};

pub const SCORECARD: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("since", "90m|24h|7d"),
    Flag::optional("runtime", "id"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "scorecard",
    rank: 200,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::EffectFree,
    windows_listed: true,
    routes: &[
        RouteSpec::new("scorecard", SCORECARD).about("show the project scorecard / 顯示專案記分板"),
    ],
};
