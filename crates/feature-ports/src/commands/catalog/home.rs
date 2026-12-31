use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON, PROJECT};

const TASK: Flag = Flag::optional("task", "id");

const PROPOSED: Flag = Flag::switch("proposed");
const ONLY: Flag = Flag::optional("only", "path,path");

/// What `home open` and `home close` obey: open and close both read the
/// task scope and support JSON output.
pub const HOME_OPEN: &[Flag] = &[PROPOSED, ONLY, ACTOR, PROJECT, TASK, DATA_DIR, JSON];

pub const HOME_CHANGE: &[Flag] = &[ACTOR, PROJECT, TASK, DATA_DIR, JSON];

pub const HOME_LIST: &[Flag] = &[PROJECT, DATA_DIR, JSON];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "home",
    rank: 121,
    bound: true,
    words: &[
        "open",
        "close",
        "list",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: false,
    routes: &[
        RouteSpec::new("home open", HOME_OPEN).positional("[<path>]").about("open one file or folder of this computer, read-only, to the project's agents (or one task's); --proposed opens what the project's files name / 將這台電腦的一個檔案或資料夾以唯讀方式開放給專案（或單一任務）的代理；--proposed 開放專案檔案所指名的路徑"),
        RouteSpec::new("home close", HOME_CHANGE).positional("<path>").about("close an opened path / 關閉已開放的路徑"),
        RouteSpec::new("home list", HOME_LIST).about("list the project's opened paths and what is proposed / 列出專案已開放的路徑與提議開放的路徑"),
    ],
};
