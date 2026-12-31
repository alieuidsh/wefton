use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

pub const TASK: &[Flag] = &[
    ACTOR,
    PROJECT,
    Flag::optional("reason", "text"),
    Flag::optional("waive-review", "text"),
    DATA_DIR,
    Flag::switch("force"),
    Flag::switch("drop"),
    Flag::switch("answered"),
];
pub const TASK_REPORT: &[Flag] = &[
    ACTOR,
    PROJECT,
    DATA_DIR,
    JSON,
    Flag::optional("summary", "text"),
    Flag::optional("artifact", "text"),
    Flag::optional("check", "text"),
    Flag::optional("owner-epoch", "epoch"),
];

pub const TASK_PRECHECK: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::optional("tip", "sha"),
    Flag::optional("version", "n"),
    Flag::optional("key", "key"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const TASK_CREATE: &[Flag] = &[
    Flag::optional("tier", "T0|T1|T2|T3"),
    Flag::required_path("brief-file"),
    Flag::switch("example"),
    Flag::optional("depends-on", "task-id"),
    Flag::optional("request-id", "id"),
    Flag::optional("due", "when"),
    PROJECT,
    ACTOR,
    DATA_DIR,
    JSON,
];
pub const TASK_SHOW: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, JSON, Flag::switch("brief-raw")];
const TASK_REPLY: &[Flag] = &[PROJECT, ACTOR, DATA_DIR];
pub const TASK_LIST: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, JSON];

pub const TASK_WAIVE_CHECKS: &[Flag] =
    &[ACTOR, PROJECT, Flag::required("reason", "text"), DATA_DIR];

pub const TASK_RETURN: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::required("reason", "text"),
    Flag::optional("to", "seat"),
    Flag::optional("base", "repaired|before-repair"),
    DATA_DIR,
];

pub const TASK_WAIVE_DEPENDENCY: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::required("depends-on", "task-id"),
    DATA_DIR,
];

pub const TASK_HANDOVER: &[Flag] = &[
    PROJECT,
    ACTOR,
    Flag::required("agent", "id"),
    DATA_DIR,
    JSON,
    Flag::switch("without-work"),
];

pub const TASK_SET_DUE: &[Flag] = &[
    Flag::optional("due", "when"),
    PROJECT,
    ACTOR,
    DATA_DIR,
    JSON,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "task",
    rank: 250,
    bound: true,
    words: &[
        "close",
        "precheck",
        "report",
        "create",
        "show",
        "reply",
        "waive-checks",
        "return",
        "list",
        "hand-over",
        "set-due",
        "waive-dependency",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("task close", TASK).positional("<task-id>"),
        RouteSpec::new("task precheck", TASK_PRECHECK).positional("[<task-id>]").about("run the assigned task’s checks as its agent / 由負責代理執行任務檢查"),
        RouteSpec::new("task report", TASK_REPORT).positional("<task-id>").about("submit the worker’s result and check evidence / 提交工作者結果與檢查證據"),
        RouteSpec::new("task create", TASK_CREATE),
        RouteSpec::new("task show", TASK_SHOW).positional("<task-id>"),
        RouteSpec::new("task reply", TASK_REPLY).positional("<turn-id>"),
        RouteSpec::new("task waive-checks", TASK_WAIVE_CHECKS).positional("<task-id>"),
        RouteSpec::new("task return", TASK_RETURN).positional("<task-id>"),
        RouteSpec::new("task list", TASK_LIST).about("list the tasks of a project / 列出專案的任務"),
        RouteSpec::new("task hand-over", TASK_HANDOVER).positional("<task-id>").about("give a task to another seat / 將任務移交給另一席位"),
        RouteSpec::new("task waive-dependency", TASK_WAIVE_DEPENDENCY).positional("<task-id>"),
        RouteSpec::new("task set-due", TASK_SET_DUE).positional("<task-id> [<when>]").about("set the task deadline / 設定任務到期時間"),
    ],
};
