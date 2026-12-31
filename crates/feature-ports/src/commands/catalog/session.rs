use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, AGENT, DATA_DIR, Flag, JSON, PROJECT};

pub const SESSION_RUN: &[Flag] = &[
    AGENT,
    PROJECT,
    ACTOR,
    Flag::optional("model", "model"),
    Flag::optional("effort", "effort"),
    Flag::optional("poll-ms", "ms"),
    Flag::optional("max-hops", "n"),
    Flag::optional_path("instructions"),
    Flag::switch("no-instructions"),
    Flag::optional("context", "policy"),
    Flag::optional("run-id", "id"),
    DATA_DIR,
    Flag::switch("write"),
    Flag::switch("once"),
    Flag::switch("fresh"),
    Flag::switch("ignore-quota"),
];

pub const SESSION_STOP: &[Flag] = &[
    AGENT,
    Flag::required("actor", "actor"),
    PROJECT,
    Flag::optional("grace", "duration"),
    DATA_DIR,
    Flag::switch("force-unconfirmed"),
];

pub const SESSION_RECOVER: &[Flag] = &[
    Flag::required("project", "id"),
    Flag::optional("session", "id"),
    Flag::switch("dry-run"),
    JSON,
    DATA_DIR,
];

pub const SESSION_HOLDS: &[Flag] = &[PROJECT, JSON, DATA_DIR];

pub const SESSION_RELEASE: &[Flag] = &[
    Flag::required("project", "id"),
    Flag::required("work", "ref"),
    Flag::required("outcome", "settled|abandoned"),
    Flag::required("reason", "text"),
    ACTOR,
    JSON,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "session",
    rank: 210,
    bound: true,
    words: &[
        "run",
        "recover",
        "holds",
        "release",
    ],
    extra_usage: &[
        "session stop",
    ],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: true,
    routes: &[
        RouteSpec::new("session run", SESSION_RUN).about("run an agent session / 執行代理工作階段"),
        RouteSpec::new("session recover", SESSION_RECOVER).about("recover interrupted work / 復原中斷的工作"),
        RouteSpec::new("session holds", SESSION_HOLDS).about("list held work / 列出暫停的工作"),
        RouteSpec::new("session release", SESSION_RELEASE).about("resolve held work / 解除工作暫停"),
        RouteSpec::new("session stop", SESSION_STOP).about("stop an agent session / 停止代理工作階段"),
    ],
};
