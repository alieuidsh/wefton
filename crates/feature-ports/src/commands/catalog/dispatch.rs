use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, PROJECT};

pub const DISPATCH_PLAN: &[Flag] = &[
    Flag::optional("tier", "T0|T1|T2|T3"),
    PROJECT,
    ACTOR,
    Flag::optional("goal", "text"),
    Flag::optional("task", "task-id"),
    Flag::repeatable_path("file"),
    Flag::optional("est-lines", "n"),
    Flag::repeatable("part", "spec"),
    Flag::repeatable_path("inflight-file"),
    Flag::switch("no-cross-vendor"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const DISPATCH_LAUNCH: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("plan", "plan-id"),
    Flag::optional("role", "worker|reviewer"),
    Flag::optional("name", "name"),
    Flag::optional("effort", "effort"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const DISPATCH_SHOW: &[Flag] = &[
    Flag::optional("plan", "plan-id"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const DISPATCH_RECORD: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("goal-id", "id"),
    Flag::optional("task-id", "id"),
    Flag::optional("attempt-id", "id"),
    Flag::optional("kind", "worker|review"),
    Flag::optional("plan-id", "plan-id"),
    Flag::optional("runtime", "runtime"),
    Flag::optional("model", "model"),
    Flag::optional("effort", "effort"),
    Flag::optional("tier", "tier"),
    Flag::optional("wall-seconds", "n"),
    Flag::optional("verdict", "verdict"),
    Flag::optional("quota-pct", "pct"),
    Flag::optional("cost-usd", "usd"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const DISPATCH_TELEMETRY: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("idle-minutes", "minutes"),
    Flag::optional("throughput-minimum", "n"),
    Flag::optional("throughput-window-minutes", "minutes"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const DISPATCH_CHECK: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("tier", "tier"),
    Flag::optional("elapsed-minutes", "minutes"),
    Flag::switch("json"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "dispatch",
    rank: 280,
    bound: true,
    words: &[
        "plan",
        "launch",
        "show",
        "record",
        "telemetry",
        "check",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("dispatch check", DISPATCH_CHECK),
        RouteSpec::new("dispatch launch", DISPATCH_LAUNCH),
        RouteSpec::new("dispatch plan", DISPATCH_PLAN),
        RouteSpec::new("dispatch record", DISPATCH_RECORD),
        RouteSpec::new("dispatch show", DISPATCH_SHOW),
        RouteSpec::new("dispatch telemetry", DISPATCH_TELEMETRY),
    ],
};
