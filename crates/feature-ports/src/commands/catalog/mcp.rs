use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::Flag;

pub const MCP: &[Flag] = &[
    Flag::optional("profile", "role"),
    Flag::optional("mcp-surface", "v1|legacy"),
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "mcp",
    rank: 95,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::Native,
    windows_listed: true,
    routes: &[
        RouteSpec::new("mcp", MCP).about("serve wefton over MCP on stdin/stdout / 以 MCP 在標準輸入輸出上提供 wefton"),
    ],
};
