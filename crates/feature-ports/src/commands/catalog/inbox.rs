use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const INBOX: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, JSON];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "inbox",
    rank: 245,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::Native,
    windows_listed: true,
    routes: &[
        RouteSpec::new("inbox", INBOX).about("show what waits for the leader, each with its next command / 顯示等待負責人的事項與下一步"),
    ],
};
