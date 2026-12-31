use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const SETUP: &[Flag] = &[
    Flag::optional_path("runtime-binary"),
    Flag::optional_path("runtime-list-file"),
    Flag::optional("operation", "operation"),
    Flag::optional("lang", "language"),
    Flag::optional_path("answers-file"),
    Flag::optional("review", "standard|t3-only|off"),
    Flag::optional_path("sandbox"),
    Flag::optional("actor", "actor"),
    Flag::optional_path("login-volume"),
    Flag::optional_path("login-file"),
    Flag::optional("login-not-before", "login-not-before"),
    Flag::optional("runtime", "id"),
    Flag::optional("variant", "variant"),
    Flag::optional("name", "name"),
    Flag::optional("id", "id"),
    Flag::optional("target", "target"),
    // The admission refusals tell the person to pass these; setup
    // must accept them so the instruction can be followed.
    Flag::switch("confirm-unsigned-runtime"),
    Flag::optional("unverified-updates", "ask|auto"),
    Flag::switch("machine"),
    Flag::switch("json"),
    Flag::switch("defaults"),
    Flag::switch("confirm"),
    Flag::switch("no-project"),
    Flag::switch("overwrite"),
    Flag::switch("confirmed"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "setup",
    rank: 230,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::ProbeCheck,
    windows_listed: true,
    routes: &[
        RouteSpec::new("setup", SETUP).about("initialize the data directory, sandbox config and sign-in / 初始化資料目錄、沙盒設定與登入"),
    ],
};
