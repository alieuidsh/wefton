use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, PROJECT};

/// What `leader status` obeys: which project. `--actor` still parses:
/// the identity gate reads it for every command.
pub const LEADER_STATUS: &[Flag] = &[PROJECT, ACTOR, DATA_DIR];

/// What `leader acquire` and `leader renew` obey: whose lease, for how long.
pub const LEADER_ACQUIRE: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("ttl", "seconds"),
    Flag::optional("agent", "id"),
    DATA_DIR,
];

pub const LEADER_RELEASE: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, Flag::switch("force")];

pub const LEADER_TRANSFER: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::required("to", "id"),
    DATA_DIR,
    Flag::switch("force"),
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "leader",
    rank: 20,
    bound: true,
    words: &[
        "status",
        "acquire",
        "renew",
        "release",
        "transfer",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: false,
    routes: &[
        RouteSpec::new("leader acquire", LEADER_ACQUIRE),
        RouteSpec::new("leader release", LEADER_RELEASE),
        RouteSpec::new("leader renew", LEADER_ACQUIRE),
        RouteSpec::new("leader status", LEADER_STATUS),
        RouteSpec::new("leader transfer", LEADER_TRANSFER),
    ],
};
