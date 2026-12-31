use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

/// Every runner flag, for the first parse: the handler knows the verb
/// only after parsing, then refuses the flags its verb ignores.
pub const RUNNER: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("interval", "seconds"),
    Flag::optional("since", "cursor"),
    Flag::switch("once"),
    Flag::switch("paused"),
    Flag::switch("no-restart"),
    Flag::switch("daemon"),
    Flag::switch("json"),
    Flag::switch("keep-auto-start"),
    DATA_DIR,
];

/// What `runner start` obeys: the daemon's cadence, pause and restart.
pub const RUNNER_START: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("interval", "seconds"),
    Flag::switch("paused"),
    Flag::switch("no-restart"),
    Flag::switch("daemon"),
    DATA_DIR,
];

/// What `runner run` obeys: one round, with --once required.
pub const RUNNER_RUN: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::switch("once"),
    Flag::switch("paused"),
    Flag::switch("no-restart"),
    DATA_DIR,
];

/// What `runner status` obeys: which project, from which cursor.
pub const RUNNER_STATUS: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("since", "cursor"),
    Flag::switch("json"),
    DATA_DIR,
];

/// What `runner stop` obeys: which project, and whether its auto-start stays.
pub const RUNNER_STOP: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::switch("json"),
    Flag::switch("keep-auto-start"),
    DATA_DIR,
];

pub const RUNNER_RESUME: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const RUNNER_WATCHDOG: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "runner",
    rank: 170,
    bound: true,
    words: &[
        "start",
        "stop",
        "status",
        "run",
        "resume",
        "watchdog",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: true,
    routes: &[
        RouteSpec::new("runner resume", RUNNER_RESUME),
        RouteSpec::new("runner run", RUNNER_RUN).windows_state(),
        RouteSpec::new("runner start", RUNNER_START),
        RouteSpec::new("runner status", RUNNER_STATUS).windows_state(),
        RouteSpec::new("runner stop", RUNNER_STOP),
        RouteSpec::new("runner watchdog", RUNNER_WATCHDOG).about("requires a stall-zero-b build. Use runner status in the standard build / 需要 stall-zero-b 建置，標準版請用 runner status"),
    ],
};
