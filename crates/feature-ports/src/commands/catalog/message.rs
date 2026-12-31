use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag};

pub const MESSAGE: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const MESSAGE_SETTLE: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::required("outcome", "done|dropped"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const MESSAGE_SHOW: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const MESSAGE_SEND: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::optional("task", "id"),
    Flag::optional("wait", "seconds"),
    Flag::switch("json"),
    DATA_DIR,
];

pub const MESSAGE_RESEND: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::optional("id", "id"),
    Flag::switch("json"),
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "message",
    rank: 100,
    bound: true,
    words: &[
        "send",
        "show",
        "withdraw",
        "retry",
        "settle",
        "resend",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("message send", MESSAGE_SEND).positional("<agent> <text>").about("Tell a working agent something: into the running turn for Codex (and ACP programs that announce steering), or the next turn for other vendors / 傳話給工作中的代理：Codex（及有宣告 steering 的 ACP 程式）送進進行中的回合，其他廠商等下一回合"),
        RouteSpec::new("message show", MESSAGE_SHOW).positional("<message-id>").about("Show the whole text of one message / 顯示一則訊息的完整文字"),
        RouteSpec::new("message retry", MESSAGE).positional("<message-id>"),
        RouteSpec::new("message withdraw", MESSAGE).positional("<message-id>"),
        RouteSpec::new("message settle", MESSAGE_SETTLE).positional("<message-id>").about("Settle an uncertain send as done or dropped / 將傳送結果不明的訊息結案為已完成或捨棄"),
        RouteSpec::new("message resend", MESSAGE_RESEND).about("Send the same message again, with an answer wanted / 將同一訊息重送一次，並要求回覆"),
    ],
};
