use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

const FLAGS: &[Flag] = &[Flag::switch("no-canary"), Flag::switch("clean"), DATA_DIR];
const WINDOWS_FLAGS: &[Flag] = &[
    FLAGS[0],
    Flag::switch("fix"),
    Flag::switch("clean"),
    DATA_DIR,
];
const ROUTE: RouteSpec = RouteSpec::new("doctor", FLAGS)
    .with_windows_flags(WINDOWS_FLAGS)
    .about("check the host and data directory without changing anything unless --clean (--fix on Windows) / 檢查主機與資料目錄，不變更任何狀態，除非 --clean（Windows 上為 --fix）");

pub const DOCTOR: &[Flag] = ROUTE.flags;

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "doctor",
    rank: 40,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: true,
    routes: &[ROUTE],
};
