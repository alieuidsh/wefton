use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{ACTOR, DATA_DIR, Flag, JSON};

const PROJECT: Flag = Flag::required("project", "id");

pub const SKILL_ADD: &[Flag] = &[
    PROJECT,
    Flag::optional("for", "role"),
    ACTOR,
    DATA_DIR,
    JSON,
];

pub const SKILL_REMOVE: &[Flag] = &[PROJECT, ACTOR, DATA_DIR, JSON];

pub const SKILL_LIST: &[Flag] = &[PROJECT, DATA_DIR, JSON];

pub const SKILL_ROUTE: &[Flag] = &[
    DATA_DIR,
    PROJECT,
    Flag::required("task", "text"),
    Flag::optional("top", "count"),
    JSON,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "skill",
    rank: 220,
    bound: true,
    words: &[
        "add",
        "list",
        "remove",
        "route",
    ],
    extra_usage: &[],
    windows: WindowsRoute::LinuxOnly,
    windows_listed: true,
    routes: &[
        RouteSpec::new("skill add", SKILL_ADD).positional("<folder>").about("approve a skill's folder (SKILL.md and its files) as it is now, for the project's agents or one role / 以目前內容核准技能資料夾（SKILL.md 與其檔案），供專案的代理或單一角色使用"),
        RouteSpec::new("skill list", SKILL_LIST).about("list the project's skills and whether their folders changed / 列出專案的技能及資料夾是否已變更"),
        RouteSpec::new("skill remove", SKILL_REMOVE).positional("<name>").about("take an approval back; the folder stays / 收回核准；資料夾保留"),
        RouteSpec::new("skill route", SKILL_ROUTE).about("show which skills a task's text finds / 顯示任務文字會找到哪些技能"),
    ],
};
