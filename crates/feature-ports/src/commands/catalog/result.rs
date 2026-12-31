use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const RESULT_ACK: &[Flag] = &[
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::required("result", "result"),
    Flag::required("disposition", "disposition"),
    Flag::required("reason", "reason"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "result",
    rank: 140,
    bound: true,
    words: &[
        "ack",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("result ack", RESULT_ACK).about("Result acknowledgement is unavailable in the standard release. Read the task instead. / 標準版無法確認結果，請查看任務。"),
    ],
};
