use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const CODE_INDEX_BUILD: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("repo-root"),
    Flag::optional("rev", "commit"),
    Flag::optional("space", "id"),
    Flag::switch("force-full"),
    Flag::optional("exclude", "glob"),
    DATA_DIR,
    Flag::switch("json"),
];

pub const CODE_INDEX_STATUS: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("index-dir"),
    DATA_DIR,
    Flag::switch("json"),
];

pub const CODE_INDEX_VERIFY: &[Flag] =
    &[Flag::optional("repo", "id"), DATA_DIR, Flag::switch("json")];

pub const CODE_INDEX_PRUNE: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional("grace-ms", "ms"),
    DATA_DIR,
    Flag::switch("json"),
];

pub const CODE_INDEX_EXPERIMENT: &[Flag] = &[
    Flag::required_path("task-set"),
    Flag::required_path("out-json"),
    Flag::required_path("out-table"),
    Flag::optional_path("usage-records"),
    Flag::switch("offline-smoke"),
    DATA_DIR,
    Flag::switch("json"),
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "index",
    rank: 60,
    bound: true,
    words: &[
        "build",
        "status",
        "verify",
        "prune",
        "experiment",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("index build", CODE_INDEX_BUILD).about("build or incrementally update a code index generation / 建置或增量更新程式碼索引世代"),
        RouteSpec::new("index experiment", CODE_INDEX_EXPERIMENT).about("run paired A/B code index savings experiment and emit JSON + table / 執行程式碼索引配對節省實驗並輸出 JSON 與表格"),
        RouteSpec::new("index prune", CODE_INDEX_PRUNE).about("prune expired code index generations outside grace / 清理逾期的程式碼索引世代"),
        RouteSpec::new("index status", CODE_INDEX_STATUS).about("show code index status and skip counters / 顯示程式碼索引狀態與略過計數"),
        RouteSpec::new("index verify", CODE_INDEX_VERIFY).about("verify immutable code index integrity / 驗證不可變程式碼索引完整性"),
    ],
};
