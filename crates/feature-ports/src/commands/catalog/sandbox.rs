use super::{GroupSpec, RouteSpec, WindowsRoute};
use crate::commands::flags::{AGENT, DATA_DIR, Flag, JSON};

pub const SANDBOX_EXPLAIN: &[Flag] = &[
    Flag::required("agent", "id"),
    Flag::required("agent-sid", "sid"),
    Flag::required("env-sid", "sid"),
    Flag::optional("login-sid", "sid"),
    Flag::optional_path("path"),
    JSON,
    DATA_DIR,
];

pub const SANDBOX_PROBE: &[Flag] = &[Flag::required("mode", "process-container"), JSON, DATA_DIR];

const REGISTRY_KEY: Flag = Flag::optional("registry-key", "key");
pub const SANDBOX_PROVE: &[Flag] = &[DATA_DIR];
pub const SANDBOX_REVOKE: &[Flag] = &[Flag::required_switch("all"), REGISTRY_KEY, DATA_DIR];
pub const SANDBOX_SETUP: &[Flag] = &[REGISTRY_KEY, DATA_DIR];
pub const SANDBOX_SPACE: &[Flag] = &[AGENT, DATA_DIR];

pub const SANDBOX_CLEAR_GRANT: &[Flag] = &[JSON, DATA_DIR];

#[rustfmt::skip]
pub(super) const GROUP: GroupSpec = GroupSpec {
    group: "sandbox",
    rank: 180,
    bound: true,
    words: &[
        "explain",
        "probe",
        "clear-grant",
        "prove",
        "revoke",
        "setup",
        "space",
    ],
    extra_usage: &[],
    windows: WindowsRoute::NativeOnWindows,
    windows_listed: false,
    routes: &[
        RouteSpec::new("sandbox clear-grant", SANDBOX_CLEAR_GRANT).positional("<record>").about("remove a grant record that blocks new spaces once its owner has exited / 在擁有程序結束後，移除阻擋新空間的授權紀錄"),
        RouteSpec::new("sandbox explain", SANDBOX_EXPLAIN).about("check access under the agent token without starting a process / 以代理身分檢查存取權限，不啟動任何程序"),
        RouteSpec::new("sandbox probe", SANDBOX_PROBE).about("prove or refuse the optional process-container mode on this Windows build / 在此 Windows 組建上驗證或拒絕選用的 process-container 模式"),
        RouteSpec::new("sandbox prove", SANDBOX_PROVE).about("run the canary space probes and report each one / 執行金絲雀空間探測並逐項回報"),
        RouteSpec::new("sandbox revoke", SANDBOX_REVOKE).about("remove every wefton access entry / 移除所有 wefton 存取項目"),
        RouteSpec::new("sandbox setup", SANDBOX_SETUP).about("set up the Windows sandbox identities and access entries / 設定 Windows 沙盒身分與存取項目"),
        RouteSpec::new("sandbox space", SANDBOX_SPACE).positional("<create|retire>").about("create or delete an agent space with its recorded access entries / 建立或刪除代理空間及其記錄的存取項目"),
    ],
};
