use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON};

pub const REVIEW_ASSIGN: &[Flag] = &[
    Flag::optional("task", "id"),
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("reviewer", "id"),
    Flag::optional("note", "note"),
    Flag::optional_path("focus-file"),
    Flag::optional("audit-of", "audit-of"),
    Flag::optional("part", "part"),
    Flag::optional("area", "area"),
    Flag::switch("override-diversity"),
    JSON,
    DATA_DIR,
];

pub const REVIEW_RECORD: &[Flag] = &[
    Flag::optional("task", "id"),
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::required("reviewer", "id"),
    Flag::optional("verdict", "verdict"),
    Flag::optional("summary", "text"),
    Flag::optional("request", "request"),
    Flag::optional_path("findings-file"),
    Flag::switch("close"),
    DATA_DIR,
];

pub const REVIEW_VERIFY: &[Flag] = &[
    Flag::required("task", "id"),
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    DATA_DIR,
];

pub const REVIEW_LEDGER_QUERY: &[Flag] = &[
    Flag::optional("task", "id"),
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::optional("batch", "id"),
    Flag::optional("purpose", "purpose"),
    Flag::optional("limit", "count"),
    Flag::optional("cursor", "cursor"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const REVIEW_LEDGER_EXPLAIN: &[Flag] = &[
    Flag::optional("task", "id"),
    Flag::optional("choice", "id"),
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const REVIEW_LEDGER_EXPORT: &[Flag] = &[
    Flag::required("task", "id"),
    Flag::optional("project", "id"),
    Flag::optional("actor", "actor"),
    Flag::required_path("out"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const REVIEW_LEDGER_VERIFY: &[Flag] = &[
    Flag::optional_path("bundle"),
    Flag::optional("project", "id"),
    Flag::optional("task", "id"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const REVIEW_BISECT: &[Flag] = &[
    Flag::required("project", "id"),
    Flag::required("base", "oid"),
    Flag::required("members", "oids"),
    Flag::required("integration-ref", "ref"),
    ACTOR,
    DATA_DIR,
];

pub const REVIEW_PROMOTE: &[Flag] = &[
    Flag::required("project", "id"),
    Flag::required("expect-main", "oid"),
    Flag::optional("version", "n"),
    Flag::optional("task", "id"),
    Flag::optional("integration-ref", "ref"),
    Flag::optional("batch", "id"),
    Flag::optional("expect-tip", "oid"),
    Flag::optional("no-check-reason", "text"),
    ACTOR,
    DATA_DIR,
];

pub const REVIEW_INTEGRATE: &[Flag] = &[
    Flag::optional("project", "id"),
    ACTOR,
    Flag {
        required: true,
        ..JSON
    },
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "review",
    rank: 150,
    bound: true,
    words: &[
        "assign",
        "bisect",
        "integrate",
        "ledger",
        "promote",
        "record",
        "verify",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: true,
    routes: &[
        RouteSpec::new("review assign", REVIEW_ASSIGN).positional("[<task-id>]"),
        RouteSpec::new("review bisect", REVIEW_BISECT).about("bisect a batch failure / 二分定位批次失敗"),
        RouteSpec::new("review integrate", REVIEW_INTEGRATE).about("read one JSON request from stdin (v=1, op and operation fields) / 從標準輸入讀取單一 JSON 請求，含 v=1、op 和操作欄位"),
        RouteSpec::new("review ledger explain", REVIEW_LEDGER_EXPLAIN).about("explain a model choice / 解釋模型選擇"),
        RouteSpec::new("review ledger export", REVIEW_LEDGER_EXPORT).about("export a run as a verifiable bundle / 匯出可驗證的執行包"),
        RouteSpec::new("review ledger query", REVIEW_LEDGER_QUERY).about("query the review ledger history / 查詢審查帳本歷史"),
        RouteSpec::new("review ledger verify", REVIEW_LEDGER_VERIFY).about("verify a run bundle or live run / 驗證執行包或即時執行"),
        RouteSpec::new("review promote", REVIEW_PROMOTE).about("promote reviewed work to main / 推進主分支"),
        RouteSpec::new("review record", REVIEW_RECORD).positional("[<task-id>]").about("record structured findings / 記錄結構化結果"),
        RouteSpec::new("review verify", REVIEW_VERIFY).about("verify a review submission / 驗證審查提交"),
    ],
};
