use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const MODELS_LIST: &[Flag] = &[
    Flag::optional("runtime", "id"),
    Flag::switch("json"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "models",
    rank: 155,
    bound: true,
    words: &[
        "list",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("models list", MODELS_LIST).about("list each runtime's models and efforts / 列出各工具提供的模型與思考強度"),
    ],
};
