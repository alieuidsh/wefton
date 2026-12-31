use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{DATA_DIR, Flag, JSON};

pub const LOGIN: &[Flag] = &[
    Flag::optional("timeout", "seconds"),
    Flag::switch("confirmed"),
    DATA_DIR,
];

pub const LOGIN_DATA_DIR: &[Flag] = &[DATA_DIR];
pub const LOGIN_STATUS: &[Flag] = &[DATA_DIR, JSON];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "login",
    rank: 80,
    bound: true,
    words: &[
        wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[0].1,
        wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[1].1,
        wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[2].1,
        wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[3].1,
        wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[4].1,
        "logout",
        "revoke",
        "status",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: true,
    routes: &[
        RouteSpec::new("login codex", LOGIN).about("Sign in to Codex (Windows: approve the sign-in) / 登入 Codex（Windows：核准登入）"),
        RouteSpec::new("login muse", LOGIN).about("Sign in to Muse / 登入 Muse"),
        RouteSpec::new("login grok", LOGIN).about("Sign in to Grok / 登入 Grok"),
        RouteSpec::new("login copilot", LOGIN).about("Sign in to GitHub Copilot / 登入 GitHub Copilot"),
        RouteSpec::new("login agy", LOGIN).about("Sign in to Antigravity / 登入 Antigravity"),
        RouteSpec::new("login logout codex", LOGIN).about("Sign out of wefton's Codex sign-in / 登出 wefton 的 Codex 登入"),
        RouteSpec::new("login logout muse", LOGIN).about("Sign out of wefton's Muse sign-in / 登出 wefton 的 Muse 登入"),
        RouteSpec::new("login logout grok", LOGIN).about("Sign out of wefton's Grok sign-in / 登出 wefton 的 Grok 登入"),
        RouteSpec::new("login logout copilot", LOGIN).about("Sign out of wefton's GitHub Copilot sign-in / 登出 wefton 的 GitHub Copilot 登入"),
        RouteSpec::new("login logout agy", LOGIN).about("Sign out of wefton's Antigravity sign-in / 登出 wefton 的 Antigravity 登入"),
        RouteSpec::new("login revoke codex", LOGIN_DATA_DIR).about("Revoke Codex approval / 撤銷 Codex 核准").windows_only(),
        RouteSpec::new("login status", LOGIN_STATUS).about("Show who is signed in (Windows: Codex approval) / 顯示登入狀態（Windows：Codex 核准狀態）"),
    ],
};
