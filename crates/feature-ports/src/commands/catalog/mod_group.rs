use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const MOD_LIST: &[Flag] = &[PROJECT, JSON, DATA_DIR];

pub const MOD_CHECK: &[Flag] = &[JSON, DATA_DIR];

pub const MOD_COPY: &[Flag] = &[Flag::optional("id", "id"), JSON, DATA_DIR];

pub const MOD_USE: &[Flag] = &[PROJECT, ACTOR, JSON, DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "mod",
    rank: 105,
    bound: true,
    words: &[
        "list",
        "check",
        "copy",
        "use",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: true,
    routes: &[
        RouteSpec::new("mod list", MOD_LIST).about("list installed mods and the project's choice / 列出已安裝的 mod 與專案的選擇"),
        RouteSpec::new("mod check", MOD_CHECK).positional("<folder>").about("check a mod folder without installing it / 檢查 mod 資料夾，但不安裝"),
        RouteSpec::new("mod copy", MOD_COPY).positional("<source> <folder>").about("copy the built-in mod as a starting point for your own / 複製內建 mod 作為自訂起點"),
        RouteSpec::new("mod use", MOD_USE).positional("<folder-or-id>").about("choose the mod for a project / 選擇專案使用的 mod"),
    ],
};
