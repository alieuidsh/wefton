use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const RUNTIME_COMMUNITY_ADD: &[Flag] = &[
    Flag::required_path("manifest"),
    Flag::required_path("runtime-binary"),
    Flag::required("pin-sha256", "sha256"),
    Flag::required_switch("accept-unverified"),
    Flag::required("actor", "actor"),
    DATA_DIR,
];

pub const RUNTIME_COMMUNITY_LIST: &[Flag] = &[DATA_DIR];

pub const RUNTIME_COMMUNITY_LOGIN: &[Flag] = &[
    Flag::required("runtime", "id"),
    Flag::optional_path("import"),
    Flag::required("actor", "actor"),
    DATA_DIR,
];

pub const RUNTIME_COMMUNITY_REMOVE: &[Flag] = &[
    Flag::required("runtime", "id"),
    Flag::required("actor", "actor"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "runtime",
    rank: 155,
    bound: true,
    words: &[
        "community",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("runtime community add", RUNTIME_COMMUNITY_ADD).about("add a program that wefton has not checked (experimental) / 加入 wefton 沒有檢查過的程式（實驗中）"),
        RouteSpec::new("runtime community list", RUNTIME_COMMUNITY_LIST).about("list the added programs (experimental) / 列出加入的程式（實驗中）"),
        RouteSpec::new("runtime community login", RUNTIME_COMMUNITY_LOGIN).about("sign in to an added program (experimental) / 登入加入的程式（實驗中）"),
        RouteSpec::new("runtime community remove", RUNTIME_COMMUNITY_REMOVE).about("remove an added program (experimental) / 移除加入的程式（實驗中）"),
    ],
};
