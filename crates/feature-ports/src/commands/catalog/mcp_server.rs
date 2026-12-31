use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

const LANG: Flag = Flag::optional("lang", "language");

pub const MCP_PROPOSE: &[Flag] = &[
    Flag::required("project", "id"),
    Flag::required("actor", "principal"),
    Flag::required("name", "name"),
    Flag::required("purpose", "text"),
    Flag::required("transport", "stdio|http|sse"),
    Flag::optional("command", "program"),
    Flag::optional("arg", "value"),
    Flag::optional("url", "address"),
    Flag::optional("env", "variable"),
    Flag::optional("tool", "name"),
    Flag::optional("network", "full|none"),
    Flag::optional("project-access", "none|read|write"),
    LANG,
    DATA_DIR,
    JSON,
];

pub const MCP_DECIDE: &[Flag] = &[
    Flag::required("principal", "principal"),
    Flag::switch("approve"),
    Flag::switch("deny"),
    Flag::optional("rationale", "text"),
    LANG,
    DATA_DIR,
    JSON,
];

pub const MCP_REVOKE: &[Flag] = &[
    Flag::required("principal", "principal"),
    Flag::optional("rationale", "text"),
    LANG,
    DATA_DIR,
    JSON,
];

pub const MCP_REPLAY: &[Flag] = &[
    Flag::required("project", "id"),
    Flag::required("actor", "principal"),
    LANG,
    DATA_DIR,
    JSON,
];

pub const MCP_LIST: &[Flag] = &[Flag::required("project", "id"), DATA_DIR, JSON];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "mcp-server",
    rank: 330,
    bound: true,
    words: &[
        "propose",
        "decide",
        "revoke",
        "list",
        "replay",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: true,
    routes: &[
        RouteSpec::new("mcp-server propose", MCP_PROPOSE).about("propose a tool server; network full shares this machine's network: internet and local services (experimental) / 提議一個工具伺服器；network full 共用這台機器的網路：網際網路和本地服務（實驗中）"),
        RouteSpec::new("mcp-server decide", MCP_DECIDE).positional("<id>").about("approve or deny a proposed tool server (experimental) / 核准或拒絕提議的工具伺服器（實驗中）"),
        RouteSpec::new("mcp-server revoke", MCP_REVOKE).positional("<id>").about("take back the approval of a tool server (experimental) / 撤回工具伺服器的核准（實驗中）"),
        RouteSpec::new("mcp-server list", MCP_LIST).about("list the tool servers of a project (experimental) / 列出專案的工具伺服器（實驗中）"),
        RouteSpec::new("mcp-server replay", MCP_REPLAY).about("finish decisions that were interrupted (experimental) / 完成中斷的決定（實驗中）"),
    ],
};
