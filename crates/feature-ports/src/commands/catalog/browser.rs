use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, PROJECT};

pub const BROWSER_OPEN: &[Flag] = &[
    Flag::optional("keep", "name"),
    Flag::switch("json"),
    PROJECT,
    ACTOR,
    DATA_DIR,
];

pub const BROWSER_SNAP: &[Flag] = &[
    Flag::switch("all"),
    Flag::switch("interactive"),
    Flag::optional("depth", "n"),
    Flag::optional("scope", "ref"),
    Flag::switch("json"),
    PROJECT,
    ACTOR,
    DATA_DIR,
];

pub const BROWSER_FIND: &[Flag] = &[Flag::switch("json"), PROJECT, ACTOR, DATA_DIR];

pub const BROWSER_ACT: &[Flag] = &[Flag::switch("json"), PROJECT, ACTOR, DATA_DIR];

pub const BROWSER_SHOT: &[Flag] = &[
    Flag::switch("full"),
    Flag::switch("json"),
    PROJECT,
    ACTOR,
    DATA_DIR,
];

pub const BROWSER_CLOSE: &[Flag] = &[Flag::switch("json"), PROJECT, ACTOR, DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "browser",
    rank: 340,
    bound: true,
    words: &[
        "open",
        "snap",
        "find",
        "act",
        "shot",
        "close",
        "batch",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("browser act", BROWSER_ACT).positional("<ref> <action> [value]").about("act on an element of the page / 操作網頁上的元素"),
        RouteSpec::new("browser batch", BROWSER_ACT).positional("-").about("run form actions from stdin with one final snapshot / 從標準輸入執行表單操作，最後取得一次快照"),
        RouteSpec::new("browser close", BROWSER_CLOSE).about("close the browser / 關閉瀏覽器"),
        RouteSpec::new("browser find", BROWSER_FIND).positional("<text>").about("find elements by their text / 依文字尋找元素"),
        RouteSpec::new("browser open", BROWSER_OPEN).positional("<url>").about("open a web page / 開啟網頁"),
        RouteSpec::new("browser shot", BROWSER_SHOT).about("take a screenshot of the page / 擷取網頁畫面"),
        RouteSpec::new("browser snap", BROWSER_SNAP).about("list the elements of the page; a snapshot is approximate: button borders and backgrounds are not drawn, so read the text, not the pixels / 列出網頁上的元素；快照只是近似：按鈕的框線和背景不會畫出來，請讀文字，不要看畫面"),
    ],
};
