use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

/// Every find flag, for the handler's first parse: the handler then
/// refuses `--regex` outside text/files and `--kind` outside
/// symbol/refs with a sentence.
pub const CODE_FIND: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("repo-root"),
    Flag::optional_path("worktree"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::switch("regex"),
    Flag::optional_path("path"),
    Flag::optional("kind", "kind"),
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("cursor", "token"),
    DATA_DIR,
    Flag::switch("json"),
];

/// What the other find verbs obey: the base flags, no `--regex`, no `--kind`.
pub const CODE_FIND_BASE: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("repo-root"),
    Flag::optional_path("worktree"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::optional_path("path"),
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("cursor", "token"),
    DATA_DIR,
    Flag::switch("json"),
];

/// What `find text` and `find files` obey: the base flags plus `--regex`.
pub const CODE_FIND_REGEX: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("repo-root"),
    Flag::optional_path("worktree"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::switch("regex"),
    Flag::optional_path("path"),
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("cursor", "token"),
    DATA_DIR,
    Flag::switch("json"),
];

/// What `find symbol` and `find refs` obey: the base flags plus `--kind`.
pub const CODE_FIND_KIND: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("repo-root"),
    Flag::optional_path("worktree"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::optional_path("path"),
    Flag::optional("kind", "kind"),
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("cursor", "token"),
    DATA_DIR,
    Flag::switch("json"),
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "find",
    rank: 50,
    bound: true,
    words: &[
        "symbol",
        "refs",
        "callers",
        "callees",
        "impact",
        "text",
        "files",
        "related",
        "outline",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("find callees", CODE_FIND_BASE).positional("<query>").about("find callees of a symbol / 查詢符號被呼叫者"),
        RouteSpec::new("find callers", CODE_FIND_BASE).positional("<query>").about("find callers of a symbol / 查詢符號呼叫者"),
        RouteSpec::new("find files", CODE_FIND_REGEX).positional("[<query>]").about("list indexed repository files matching a filter / 列出符合條件的索引檔案"),
        RouteSpec::new("find impact", CODE_FIND_BASE).positional("<query>").about("find transitive callers impacted by a symbol / 查詢符號影響範圍"),
        RouteSpec::new("find outline", CODE_FIND_BASE).positional("[<query>]").about("list symbol outline for a file / 列出檔案符號大綱"),
        RouteSpec::new("find refs", CODE_FIND_KIND).positional("<query>").about("find symbol references in the code index / 查詢符號參考位置"),
        RouteSpec::new("find related", CODE_FIND_BASE).positional("<query>").about("rank related code hits by identifier and symbol fusion / 綜合識別碼與符號查詢相關程式碼"),
        RouteSpec::new("find symbol", CODE_FIND_KIND).positional("<query>").about("find symbol definitions in the code index / 查詢程式碼索引中的符號定義"),
        RouteSpec::new("find text", CODE_FIND_REGEX).positional("<query>").about("search repository text via trigram prefilter / 使用三元組前篩搜尋文字"),
    ],
};
