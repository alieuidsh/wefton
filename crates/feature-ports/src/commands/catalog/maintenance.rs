use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

pub const MAINTENANCE: &[Flag] = &[
    Flag::optional("actor", "actor"),
    Flag::optional("project", "id"),
    Flag::repeatable("only", "only"),
    Flag::repeatable("kind", "kind"),
    Flag::repeatable("agent", "id"),
    Flag::switch("apply-models"),
    Flag::switch("no-apply-models"),
    Flag::switch("force"),
    Flag::switch("dry-run"),
    Flag::switch("if-due"),
    JSON,
    DATA_DIR,
];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "maintenance",
    rank: 90,
    bound: true,
    words: &[
        "",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: true,
    routes: &[
        RouteSpec::new("maintenance", MAINTENANCE).about("run a maintenance pass, or only when due with --if-due / 執行維護，或以 --if-due 僅在到期時執行"),
    ],
};
