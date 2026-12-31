use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, ID, JSON, PROJECT};

pub const PROJECT_OPEN: &[Flag] = &[
    ACTOR,
    Flag::optional("name", "name"),
    Flag::optional_path("repo"),
    Flag::optional("main-branch", "name"),
    Flag::optional_path("worktree"),
    Flag::optional_path("evidence-dir"),
    Flag::optional("owner-agent", "id"),
    Flag::optional_path("sandbox-checks"),
    DATA_DIR,
];

pub const PROJECT_SET_MAIN_BRANCH: &[Flag] = &[PROJECT, ACTOR, DATA_DIR];

pub const PROJECT_MOVE: &[Flag] = &[PROJECT, Flag::required_path("repo"), ACTOR, DATA_DIR];

pub const PROJECT_LIMITS_SHOW: &[Flag] = &[PROJECT, DATA_DIR];

pub const PROJECT_LIMITS_SET: &[Flag] = &[PROJECT, ACTOR, DATA_DIR];

pub const PROJECT_LIMITS_SPACES: &[Flag] =
    &[PROJECT, Flag::optional("space", "id"), JSON, DATA_DIR];

pub const PROJECT_MEMORY_ADD: &[Flag] = &[PROJECT, Flag::optional("text", "text"), JSON, DATA_DIR];

pub const PROJECT_MEMORY_LIST: &[Flag] = &[
    PROJECT,
    Flag::optional("offset", "bytes"),
    Flag::optional("max-bytes", "bytes"),
    JSON,
    DATA_DIR,
];

pub const PROJECT_MEMORY_REMOVE: &[Flag] = &[PROJECT, ID, JSON, DATA_DIR];

pub const PROJECT_CHECKS_REFRESH: &[Flag] =
    &[PROJECT, Flag::optional("check", "name"), ACTOR, DATA_DIR];

pub const PROJECT_CHECKS_REQUIRE: &[Flag] =
    &[PROJECT, Flag::required("check", "name"), ACTOR, DATA_DIR];

pub const PROJECT_CHECKS_SET: &[Flag] = &[PROJECT, Flag::required_path("file"), ACTOR, DATA_DIR];

pub const PROJECT_CHECKS_SHOW: &[Flag] = &[PROJECT, ACTOR, DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "project",
    rank: 110,
    bound: true,
    words: &[
        "open",
        "set-main-branch",
        "move",
        "limits",
        "memory",
        "checks",
    ],
    extra_usage: &[],
    windows: WindowsRoute::StateRoute,
    windows_listed: true,
    routes: &[
        RouteSpec::new("project limits set", PROJECT_LIMITS_SET).positional("<key>=<value> [...]").about("set project limits: build cache caps in GB (all projects 8-200, one project 4-50 by free disk, 5-50 stay free); kept build entry cap in entries (retention.build_cache_project_entries, default 100000); memory floor in MB under which no agent starts (a tenth of memory, 512-4096, 0 off); review.start_retry_s is the delay after a failed reviewer start (default 60 seconds) / 設定專案限制。retention.build_cache_project_gb、build_cache_total_gb：建置快取上限 GB（預設依可用磁碟空間：全部 8 至 200、單一專案 4 至 50，並保留 5 至 50 GB）；retention.build_cache_project_entries：保留建置項目數上限（預設 100000）；runner.memory_floor_mb：可用記憶體低於此值不啟動新代理（預設總量十分之一，512 至 4096 MB，0 關閉）；review.start_retry_s：審查代理啟動失敗後的重試延遲（預設 60 秒）"),
        RouteSpec::new("project limits show", PROJECT_LIMITS_SHOW).about("show project limits / 顯示專案限制"),
        RouteSpec::new("project limits spaces", PROJECT_LIMITS_SPACES).about("list each space's quota, effective values and live usage / 列出每個空間的限額、已生效值與即時用量"),
        RouteSpec::new("project memory add", PROJECT_MEMORY_ADD).positional("[<text>]").about("add shared project memory / 新增專案共用記憶體"),
        RouteSpec::new("project memory list", PROJECT_MEMORY_LIST).about("list shared project memory / 列出專案共用記憶體"),
        RouteSpec::new("project memory remove", PROJECT_MEMORY_REMOVE).positional("[<entry-id>]").about("remove shared project memory / 移除專案共用記憶體"),
        RouteSpec::new("project open", PROJECT_OPEN).windows_state(),
        RouteSpec::new("project set-main-branch", PROJECT_SET_MAIN_BRANCH).windows_state().positional("<name>").about("set the project's main branch / 設定專案的主分支"),
        RouteSpec::new("project move", PROJECT_MOVE).windows_state().about("link a moved repository to its project again / 將搬移後的儲存庫重新連結到專案"),
        RouteSpec::new("project checks refresh", PROJECT_CHECKS_REFRESH).about("run the required checks on main / 在主分支上執行必要檢查"),
        RouteSpec::new("project checks require", PROJECT_CHECKS_REQUIRE).about("require a trialed check / 將試過的檢查列為必要"),
        RouteSpec::new("project checks set", PROJECT_CHECKS_SET).about("replace the sandbox check definitions from a file / 以檔案取代沙箱檢查定義"),
        RouteSpec::new("project checks show", PROJECT_CHECKS_SHOW).about("show the required checks with their definitions / 顯示必要檢查與其定義"),
    ],
};
