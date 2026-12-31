use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

/// Every desktop flag, for the first parse: the handler knows the verb
/// only after parsing, then refuses the flags its verb ignores.
pub const DESKTOP: &[Flag] = &[
    APPEND,
    REPLACE,
    Flag::optional("app", "command"),
    Flag::optional("display", "number"),
    Flag::optional_path("out"),
    Flag::optional("area", "x,y,w,h"),
    JSON,
    DATA_DIR,
];

/// What `desktop start` obeys: which app, on which display.
pub const DESKTOP_START: &[Flag] = &[
    Flag::optional("app", "command"),
    Flag::optional("display", "number"),
    JSON,
    DATA_DIR,
];

/// What `desktop shot` obeys: where the picture goes. `shot` writes the
/// screenshot to `--out` as an in-sandbox path (see `run_local` in
/// wefton/src/commands/desktop.rs). Deliberately never translated to a
/// host path.
pub const DESKTOP_SHOT: &[Flag] = &[
    Flag::optional_path("out"),
    Flag::optional("area", "x,y,w,h"),
    JSON,
    DATA_DIR,
];

const APPEND: Flag = Flag::switch("append");
const REPLACE: Flag = Flag::switch("replace");
pub const DESKTOP_ACT: &[Flag] = &[APPEND, REPLACE, JSON, DATA_DIR];
pub const DESKTOP_PLAIN: &[Flag] = &[JSON, DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "desktop",
    rank: 35,
    bound: true,
    words: &[
        "start",
        "tree",
        "find",
        "act",
        "batch",
        "shot",
        "stop",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: false,
    routes: &[
        RouteSpec::new("desktop act", DESKTOP_ACT).positional("[<target>] <action> [<value>]").about("act on a control, point or front window / 操作控制項、座標或前景視窗"),
        RouteSpec::new("desktop batch", DESKTOP_PLAIN).positional("-").about("run the first 24 desktop actions from stdin / 從標準輸入執行前 24 個桌面動作"),
        RouteSpec::new("desktop find", DESKTOP_PLAIN).positional("<text>").about("find accessible elements by text or /regex/ / 依文字或 /正則/ 尋找無障礙元素"),
        RouteSpec::new("desktop shot", DESKTOP_SHOT).about("save a screenshot of the private display to a file / 將私人顯示的螢幕截圖存檔"),
        RouteSpec::new("desktop start", DESKTOP_START).about("start the turn’s private display with an optional app. Install only the packages listed by wefton doctor. / 啟動本回合的私人顯示器，可附帶應用程式。只需安裝 wefton doctor 列出的套件"),
        RouteSpec::new("desktop stop", DESKTOP_PLAIN).about("stop the private display session / 停止私人顯示工作階段"),
        RouteSpec::new("desktop tree", DESKTOP_PLAIN).about("show the app's accessible element tree / 顯示應用程式的無障礙元素樹"),
    ],
};
