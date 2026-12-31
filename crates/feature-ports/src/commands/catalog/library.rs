use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, ID, JSON, LIBRARY, PROJECT, SCOPE};

pub const LIBRARY_ADD: &[Flag] = &[
    Flag::required_path("root"),
    SCOPE,
    ID,
    PROJECT,
    Flag::optional("include", "pattern"),
    Flag::optional("exclude", "pattern"),
    DATA_DIR,
    JSON,
];

pub const LIBRARY_FIND: &[Flag] = &[
    Flag::optional("query", "text"),
    LIBRARY,
    PROJECT,
    Flag::optional("limit", "count"),
    SCOPE,
    Flag::optional("mode", "mode"),
    Flag::optional("k", "count"),
    Flag::optional("byte-budget", "bytes"),
    Flag::switch("structured"),
    DATA_DIR,
    JSON,
];

pub const LIBRARY_WIKI: &[Flag] = &[
    Flag::optional("wiki-id", "id"),
    Flag::optional("source-id", "id"),
    Flag::optional("topic", "text"),
    Flag::optional_path("batch-file"),
    Flag::optional_path("answer-file"),
    Flag::optional("query", "text"),
    Flag::optional("intent", "intent"),
    Flag::optional("k", "count"),
    Flag::optional("byte-budget", "bytes"),
    PROJECT,
    DATA_DIR,
    JSON,
];

pub const LIBRARY_LIST: &[Flag] = &[SCOPE, PROJECT, DATA_DIR, JSON];

pub const LIBRARY_INDEX: &[Flag] = &[
    PROJECT,
    Flag::switch("no-embed"),
    Flag::switch("retry-failed"),
    Flag::switch("show-skipped"),
    Flag::optional("max-model-turns", "count"),
    DATA_DIR,
    JSON,
];

pub const LIBRARY_REMOVE: &[Flag] = &[PROJECT, DATA_DIR, JSON];

pub const LIBRARY_STATUS: &[Flag] = &[
    LIBRARY,
    ID,
    PROJECT,
    Flag::switch("show-skipped"),
    DATA_DIR,
    JSON,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "library",
    rank: 70,
    bound: true,
    words: &[
        "add",
        "find",
        "index",
        "list",
        "remove",
        "status",
        "wiki",
    ],
    extra_usage: &[],
    windows: WindowsRoute::Native,
    windows_listed: true,
    routes: &[
        RouteSpec::new("library add", LIBRARY_ADD),
        RouteSpec::new("library find", LIBRARY_FIND).positional("[<query> ...]"),
        RouteSpec::new("library index", LIBRARY_INDEX).positional("<library-id>"),
        RouteSpec::new("library list", LIBRARY_LIST),
        RouteSpec::new("library remove", LIBRARY_REMOVE).positional("<library-id>"),
        RouteSpec::new("library status", LIBRARY_STATUS).positional("[<library-id>]"),
        RouteSpec::new("library wiki", LIBRARY_WIKI).positional("<status|init|apply|find|lint|save|eval>").about("manage and search library wikis (experimental) / 管理及搜尋知識庫維基（實驗中）"),
    ],
};
