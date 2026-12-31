use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, KEY_FILE};

pub const BACKUP_CREATE: &[Flag] = &[Flag::required_path("output"), KEY_FILE, DATA_DIR];

pub const BACKUP_VERIFY: &[Flag] = &[KEY_FILE, DATA_DIR];

pub const BACKUP_RESTORE: &[Flag] = &[
    Flag::required_path("data-dir"),
    KEY_FILE,
    Flag::optional_path("secret-key-file"),
    Flag::switch("accept-unverified"),
    Flag::optional("actor", "actor"),
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "backup",
    rank: 0,
    bound: false,
    words: &[],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("backup create", BACKUP_CREATE),
        RouteSpec::new("backup restore", BACKUP_RESTORE).positional("<backup-dir>"),
        RouteSpec::new("backup verify", BACKUP_VERIFY).positional("<backup-dir>"),
    ],
};
