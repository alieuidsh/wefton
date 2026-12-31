use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, AGENT, DATA_DIR, Flag, JSON, LIBRARY, PROJECT};

pub const AGENT_SPAWN: &[Flag] = &[
    Flag::required("name", "name"),
    Flag::optional("task-title", "title"),
    PROJECT,
    ACTOR,
    Flag::optional("role", "role"),
    Flag::optional("runtime", "runtime"),
    Flag::optional("model", "model"),
    Flag::optional("effort", "effort"),
    Flag::optional("task-text", "text"),
    Flag::optional("from", "sender"),
    Flag::optional("request-id", "id"),
    Flag::switch("seat"),
    DATA_DIR,
    Flag::optional("author-runtime", "runtime"),
    Flag::optional("tier", "T0..T3"),
];

pub const AGENT_LIST: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, JSON];

pub const AGENT_ASK: &[Flag] = &[
    PROJECT,
    ACTOR,
    AGENT,
    Flag::required("task", "id"),
    Flag::optional("task-text", "text"),
    Flag::optional("request-id", "id"),
    Flag::optional("from", "sender"),
    DATA_DIR,
    Flag::optional("model", "model"),
    Flag::optional("effort", "effort"),
    Flag::optional("context", "policy"),
    Flag::switch("run"),
    Flag::optional("require-resource", "resource"),
    Flag::optional("tier", "T0..T3"),
];

pub const AGENT_RESUME: &[Flag] = &[
    ACTOR,
    PROJECT,
    Flag::optional("agent", "id-or-name"),
    DATA_DIR,
];

pub const AGENT_RETIRE: &[Flag] = &[
    Flag::optional("agent", "id-or-name"),
    ACTOR,
    PROJECT,
    DATA_DIR,
    Flag::switch("keep-refs"),
    Flag::switch("keep-state"),
];

pub const AGENT_SET_MODEL: &[Flag] = &[
    Flag::optional("agent", "id-or-name"),
    ACTOR,
    PROJECT,
    DATA_DIR,
    Flag::optional("model", "model"),
    Flag::optional("effort", "effort"),
    Flag::switch("route-default"),
];

pub const AGENT_SEARCH: &[Flag] = &[
    Flag::optional("source", "auto|code|docs"),
    Flag::optional("code-kind", "all|symbol|text|file"),
    Flag::optional("docs-mode", "hybrid|keyword|vector"),
    Flag::optional("path-glob", "glob"),
    LIBRARY,
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("cursor", "token"),
    Flag::optional("response-format", "concise|detailed"),
    Flag::optional("repo", "id"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::optional_path("worktree"),
    DATA_DIR,
    JSON,
];

pub const AGENT_RELATIONS: &[Flag] = &[
    Flag::optional("kind", "callers|callees|refs|impact"),
    Flag::optional_path("path"),
    Flag::optional("depth", "count"),
    Flag::optional("min-confidence", "high|medium|lead"),
    Flag::switch("allow-ambiguous"),
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("cursor", "token"),
    Flag::optional("response-format", "concise|detailed"),
    Flag::optional("repo", "id"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::optional_path("worktree"),
    DATA_DIR,
    JSON,
];

pub const AGENT_OUTLINE: &[Flag] = &[
    Flag::optional("kind", "kind"),
    Flag::optional("byte-budget", "bytes"),
    Flag::optional("response-format", "concise|detailed"),
    Flag::optional("repo", "id"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    Flag::optional_path("worktree"),
    DATA_DIR,
    JSON,
];

pub const AGENT_STATUS: &[Flag] = &[
    Flag::optional("repo", "id"),
    Flag::optional_path("index-dir"),
    Flag::optional("space", "id"),
    DATA_DIR,
    JSON,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "agent",
    rank: 10,
    bound: true,
    words: &[
        "ask",
        "list",
        "retire",
        "spawn",
        "set-model",
        "resume",
    ],
    extra_usage: &[],
    windows: WindowsRoute::StateRoute,
    windows_listed: true,
    routes: &[
        RouteSpec::new("agent ask", AGENT_ASK).windows_state().about("Give an agent the stored task brief. Use --task-text to supply a missing brief. --run also runs the session inline. --require-resource works only in builds that support resource requests. / 將已儲存的任務簡報交給代理。若尚無簡報，請用 --task-text 提供。--run 會一併在線執行工作階段。--require-resource 僅適用於支援資源請求的建置。"),
        RouteSpec::new("agent list", AGENT_LIST).windows_state().about("list project seats and why a seat cannot start / 列出專案席位及無法啟動的原因"),
        RouteSpec::new("agent resume", AGENT_RESUME).windows_state().positional("[<agent>]").about("resume a paused agent / 恢復已暫停的代理"),
        RouteSpec::new("agent retire", AGENT_RETIRE).windows_state().positional("[<agent>]").about("retire an agent / 將代理退役"),
        RouteSpec::new("agent set-model", AGENT_SET_MODEL).windows_state().positional("[<agent>]").about("set an agent's model / 設定代理的模型"),
        RouteSpec::new("agent spawn", AGENT_SPAWN).windows_state().about("first spawn the leader itself (agent spawn --role leader takes the lead; add --seat for no first turn) or elect one (leader acquire, or project open takes the lead), or pass --from, then spawn; --task-title is required except for reviewer and --seat; --seat creates the seat and queues no turn / 第一次請先建立 leader 本人（agent spawn --role leader 會自行接手領導，不排首回合就加 --seat）或選出 leader（leader acquire，或以 project open 接手領導），或指定 --from，再 spawn；--task-title 除 reviewer 與 --seat 外皆必填；--seat 只建席位不排回合"),
    ],
};
