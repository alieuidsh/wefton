//! Fixed, bilingual text for every platform fault and human-only step.
//!
//! Codes are the stable contract (scripts and tests match on them); the
//! wording may change. `detail` carries the observed value, never a secret.
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) code: &'static str,
    pub(crate) detail: String,
    /// The runtime whose own steps the detail holds, when it is about one.
    pub(crate) runtime: Option<String>,
}

/// Every platform-fault code the check can report: the never-loop test
/// and the fix-command test both walk this list, so a new code lands in
/// both. `zzz_unknown` guards the fall-through arm.
#[cfg(test)]
pub(crate) const ALL_CODES: [&str; 30] = [
    "bwrap_missing",
    "sandbox_namespace_denied",
    "sandbox_launch_failed",
    "sandbox_probe_timeout",
    "sandbox_probe_garbled",
    "sandbox_user_scope_unavailable",
    "sandbox_seccomp_unavailable",
    "pointer",
    "red_list_unavailable",
    "data_dir_mode",
    "data_dir_parent",
    "data_dir_owner",
    "data_dir_unusable",
    "data_dir_windows_drive",
    "sandbox_config_failed",
    "runtime_copy_unverified",
    "model_sync_failed",
    "sandbox_write_failed",
    "red_paths_readable",
    "shell_git_failed",
    "shell_git_missing",
    "shell_git_too_old",
    "network_unreachable",
    "wsl1_unsupported",
    "wsl_systemd_off",
    "wsl_memory_low",
    "project_on_windows_drive",
    "vendor_sign_in",
    "setup_use_defaults_missing",
    "zzz_unknown",
];

struct Text {
    cause_en: std::borrow::Cow<'static, str>,
    cause_zh: std::borrow::Cow<'static, str>,
    fix_en: std::borrow::Cow<'static, str>,
    fix_zh: std::borrow::Cow<'static, str>,
}

/// Extract a safe, absolute `bwrap=<path>` token from a fault detail,
/// defaulting to `/usr/bin/bwrap` when absent or unsafe.
pub(crate) fn bwrap_path_from_detail(detail: &str) -> &str {
    const DEFAULT_BWRAP: &str = "/usr/bin/bwrap";
    let Some(rest) = detail.strip_prefix("bwrap=").or_else(|| {
        detail
            .find("bwrap=")
            .and_then(|at| detail.get(at + "bwrap=".len()..))
    }) else {
        return DEFAULT_BWRAP;
    };
    let candidate = rest
        .split([';', ' ', '\t', '\n', '\r'])
        .next()
        .unwrap_or("");
    if candidate.starts_with('/')
        && candidate.len() <= 256
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'+' | b'-'))
    {
        candidate
    } else {
        DEFAULT_BWRAP
    }
}

/// Complete, persistent Ubuntu 24.04+ AppArmor profile command for `bwrap`.
/// Survives reboots and grants `userns` only to this binary instead of
/// weakening `kernel.apparmor_restrict_unprivileged_userns` for the whole host.
pub(crate) fn apparmor_profile_command(bwrap: &str) -> String {
    format!(
        "printf 'abi <abi/4.0>,\\ninclude <tunables/global>\\nprofile bwrap {bwrap} flags=(unconfined) {{\\n  userns,\\n  include if exists <local/bwrap>\\n}}\\n' | sudo tee /etc/apparmor.d/bwrap && sudo apparmor_parser -r /etc/apparmor.d/bwrap"
    )
}

/// A repair the person runs for a platform fault: whole commands plus
/// what they change. The terminal prints the commands as the next step
/// (never a bare rerun that changes nothing); the machine report carries
/// the same repair so an agent hands it to its person.
pub(crate) struct Repair {
    /// Whole, copyable command lines in run order.
    pub(crate) commands: Vec<String>,
    /// At least one command asks for the person's password (sudo).
    pub(crate) password_once: bool,
    pub(crate) changes_en: &'static str,
    pub(crate) changes_zh: &'static str,
    /// The step after the repair: a command or short prose.
    pub(crate) then_en: &'static str,
    pub(crate) then_zh: &'static str,
}

/// The data directory at the head of a data_dir fault detail
/// ("{dir} has mode ..." / "{dir} is owned by ..."), quoted for the shell.
/// Falls back to a visible placeholder the person replaces.
fn repair_dir(detail: &str, marker: &str) -> String {
    let dir = detail
        .split_once(marker)
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.is_empty() && dir.len() <= 4096)
        .filter(|dir| !dir.contains(['\n', '\r']));
    match dir {
        Some(dir) => wefton_foundation::next_command::quote(dir),
        None => "<data dir>".to_owned(),
    }
}

/// The distro of a wsl1 fault detail ("wsl1 (distro {name})"), the
/// environment, or a visible placeholder the person replaces.
fn repair_distro(detail: &str) -> String {
    let from_detail = detail
        .strip_prefix("wsl1 (distro ")
        .and_then(|rest| rest.strip_suffix(')'));
    let from_env = std::env::var("WSL_DISTRO_NAME").ok();
    from_detail
        .map(str::to_owned)
        .or(from_env)
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
        .unwrap_or_else(|| "<distro>".to_owned())
}

/// The repair for a login session without the cpu controller: `Delegate=`
/// cannot be set with `systemctl set-property` (systemd refuses the
/// property, and unquoted spaces split the value into extra arguments),
/// so the repair writes a drop-in file for `user@.service` and reloads
/// the daemon. The person then signs out fully and back in (or reboots).
/// Both commands are whole and pasteable; the terminal, the machine
/// report and the troubleshooting pages all carry these same lines.
pub(crate) fn user_scope_delegate_commands() -> Vec<String> {
    vec![
        "sudo mkdir -p /etc/systemd/system/user@.service.d && printf '[Service]\\nDelegate=cpu cpuset io memory pids\\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf"
            .to_owned(),
        "sudo systemctl daemon-reload".to_owned(),
    ]
}

/// The setup rerun a use-defaults detail names: the bare command the
/// setup flow puts in the detail (`flow_items` carries the `rerun`
/// field, without any prefix), or the command after `"rerun: "`.
/// Only a wefton command is ever returned.
fn repair_rerun(detail: &str) -> Option<String> {
    let trimmed = detail.trim();
    let rerun = if trimmed.starts_with("wefton ") {
        trimmed
    } else {
        detail.split_once("rerun: ")?.1.trim()
    };
    if rerun.starts_with("wefton ")
        && !rerun.is_empty()
        && rerun.len() <= 1024
        && !rerun.contains(['\n', '\r'])
    {
        Some(rerun.to_owned())
    } else {
        None
    }
}

/// The repair for a fault that has a command, if it has one. `detail`
/// fills paths and names; unknown details fall back to placeholders.
/// Whether the `Delegate=` repair applies to a user-scope fault with
/// this detail: memory or pids are really missing from the login
/// session's controllers file, or the person explicitly demanded a CPU
/// share (the one demand delegation can still satisfy). A scope the
/// manager refused for another reason (`systemd said: ...`) is not a
/// delegation problem, and prescribing the drop-in would change the
/// system for nothing.
fn scope_delegate_repair_applies(detail: &str) -> bool {
    detail.to_lowercase().contains("explicit cpu")
        || wefton_isolation_backends::bwrap_launch::user_scope_lacks_memory_or_pids()
}

pub(crate) fn repair(code: &str, detail: &str, runtime: Option<&str>) -> Option<Repair> {
    if code == "sandbox_user_scope_unavailable" && !scope_delegate_repair_applies(detail) {
        return None;
    }
    let setup = ("wefton setup", "wefton setup");
    let (commands, password_once, changes_en, changes_zh, (then_en, then_zh)) = match code {
        "bwrap_missing" | "shell_git_failed" | "shell_git_missing" => (
            vec![super::ubuntu_install()],
            true,
            "This installs the system packages for wefton and its private desktop (beta).",
            "此指令會安裝 wefton 和私人桌面（測試版）所需的系統套件。",
            setup,
        ),
        "sandbox_namespace_denied" | "sandbox_apparmor_profile_missing" => (
            vec![apparmor_profile_command(bwrap_path_from_detail(detail))],
            true,
            "This lets only bubblewrap create user namespaces; nothing else on this computer is changed.",
            "此指令只允許 bubblewrap 建立使用者命名空間；電腦其他部分皆不受影響。",
            setup,
        ),
        "sandbox_user_scope_unavailable" => (
            user_scope_delegate_commands(),
            true,
            "This writes a drop-in file that delegates the cpu, cpuset, io, memory and pids controllers to your login session; then log out fully and back in (or reboot).",
            "此指令會寫入一個附加設定檔，把 cpu、cpuset、io、memory 與 pids 控制器委派給您的登入工作階段；之後請完全登出後重新登入（或重新開機）。",
            setup,
        ),
        "data_dir_mode" => (
            vec![format!("chmod 700 {}", repair_dir(detail, " has mode"))],
            false,
            "This closes the data directory to other users.",
            "此指令會關閉資料目錄對其他使用者的存取權。",
            setup,
        ),
        "data_dir_owner" => (
            vec![format!(
                "sudo chown -R \"$USER\" {}",
                repair_dir(detail, " is owned")
            )],
            true,
            "This gives the data directory to your account.",
            "此指令會把資料目錄交給您的帳號。",
            setup,
        ),
        "shell_git_too_old" => (
            vec!["sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git".to_owned()],
            true,
            "This adds the Git maintainers' package source to this computer and updates Git; nothing else is changed.",
            "此指令會加入 Git 維護者的套件來源並更新 Git，不會更動其他項目。",
            setup,
        ),
        "wsl1_unsupported" => (
            vec![format!("wsl.exe --set-version {} 2", repair_distro(detail))],
            false,
            "This upgrades the distro to WSL2. Run it in Windows PowerShell.",
            "此指令會把發行版升級到 WSL2。請在 Windows PowerShell 執行。",
            (
                "Reopen the distro, then rerun `wefton setup`.",
                "請重新開啟發行版，然後重新執行 `wefton setup`。",
            ),
        ),
        "wsl_systemd_off" => (
            vec![
                "printf '[boot]\\nsystemd=true\\n' | sudo tee -a /etc/wsl.conf".to_owned(),
                "wsl.exe --shutdown".to_owned(),
            ],
            true,
            "This enables systemd in this distro. Run the second command in Windows PowerShell.",
            "此指令會在此發行版啟用 systemd。請在 Windows PowerShell 執行第二道指令。",
            (
                "Reopen the distro, then rerun `wefton setup`.",
                "請重新開啟發行版，然後重新執行 `wefton setup`。",
            ),
        ),
        "vendor_sign_in" if runtime == Some("google.agy") => (
            vec!["wefton login agy".to_owned()],
            false,
            "This signs in to Antigravity.",
            "此指令會登入 Antigravity。",
            setup,
        ),
        "model_sync_failed" => (
            vec![crate::app_entry::model_sync_repair::command().to_owned()],
            false,
            "This reruns the model list refresh.",
            "此指令會重新整理模型清單。",
            setup,
        ),
        "setup_use_defaults_missing" => {
            let rerun = repair_rerun(detail)?;
            (
                vec![rerun],
                false,
                "This reruns setup with the missing defaults.",
                "此指令會補上缺少的預設值並重新執行設定。",
                setup,
            )
        }
        _ => return None,
    };
    Some(Repair {
        commands,
        password_once,
        changes_en,
        changes_zh,
        then_en,
        then_zh,
    })
}

fn text(code: &str) -> Text {
    // One fault, one repair: the failed model sync names the one repair
    // command, like the setup `models` step and the `dispatch_no_model`
    // refusal do. The command comes from its one function, here and in
    // the machine report alike.
    if code == "model_sync_failed" {
        let repair = crate::app_entry::model_sync_repair::command();
        return Text {
            cause_en:
                "The model list could not be refreshed; the shipped default list stays in use."
                    .into(),
            cause_zh: "無法更新模型清單；沿用內建預設清單。".into(),
            fix_en: format!("Rerun `{repair}` once the runtime can reach its vendor.").into(),
            fix_zh: format!("待執行環境可連線至其供應商後，重新執行 `{repair}`。").into(),
        };
    }
    if matches!(
        code,
        "bwrap_missing" | "shell_git_failed" | "shell_git_missing"
    ) {
        let (en, zh) = match code {
            "bwrap_missing" => (
                "bubblewrap (bwrap) is not on PATH, so no sandbox space can start.",
                "PATH 中找不到 bubblewrap (bwrap)，無法建立沙盒空間。",
            ),
            "shell_git_missing" => (
                "git is not installed, so no commit can run inside the sandbox.",
                "沒有安裝 git，沙盒內無法執行提交。",
            ),
            _ => (
                "A shell or `git commit` does not work inside the sandbox.",
                "沙盒內無法啟動 shell 或執行 `git commit`。",
            ),
        };
        let install = super::ubuntu_install();
        return Text {
            cause_en: en.into(),
            cause_zh: zh.into(),
            fix_en: format!(
                "Install the packages (`{install}` on Ubuntu), check PATH and rerun `wefton setup`."
            )
            .into(),
            fix_zh: format!(
                "請安裝套件（Ubuntu：`{install}`），確認 PATH 後重新執行 `wefton setup`。"
            )
            .into(),
        };
    }
    let (cause_en, cause_zh, fix_en, fix_zh) = match code {
        "sandbox_namespace_denied" => (
            "bubblewrap cannot create user namespaces for this account.",
            "bubblewrap 無法為此帳號建立使用者命名空間。",
            "Allow unprivileged user namespaces for bwrap with a persistent AppArmor profile (Ubuntu 24.04+), then rerun `wefton setup`.",
            "請以永久 AppArmor 設定檔僅為 bwrap 允許非特權使用者命名空間（Ubuntu 24.04 以上），然後重新執行 `wefton setup`。",
        ),
        "sandbox_apparmor_profile_missing" => (
            "AppArmor restricts unprivileged user namespaces and the standard bwrap profile is missing or lacks a userns rule.",
            "AppArmor 限制非特權使用者命名空間，且標準 bwrap 設定檔不存在或缺少 userns 規則。",
            "Run `wefton doctor` to check whether bwrap can create a user namespace.",
            "請執行 `wefton doctor` 檢查 bwrap 是否能建立使用者命名空間。",
        ),
        "sandbox_launch_failed" => (
            "The sandbox space failed to start.",
            "沙盒空間無法啟動。",
            "Fix the mount or permission named in the detail, then rerun `wefton setup`.",
            "請修正詳細資訊中指出的掛載或權限問題，然後重新執行 `wefton setup`。",
        ),
        "sandbox_probe_timeout" => (
            "The sandbox probe did not finish before its deadline.",
            "沙盒探測未在期限內完成。",
            "The computer may be very busy, or a DNS lookup or the network may be stalled. Check the network, then rerun `wefton setup` when the computer is less busy.",
            "可能是電腦太忙，或 DNS 查詢、網路卡住。請檢查網路，待電腦較不忙時重新執行 `wefton setup`。",
        ),
        "sandbox_probe_garbled" => (
            "The sandbox probe ran but returned no usable result.",
            "沙盒探測已執行，但沒有回傳可用結果。",
            "Reinstall wefton (the probe is this same executable) and rerun `wefton setup`.",
            "請重新安裝 wefton（探測程式即為同一個執行檔），然後重新執行 `wefton setup`。",
        ),
        // `sandbox_user_scope_unavailable` is refined in `text_for`,
        // which sees the detail: the fix names the drop-in commands only
        // when the `Delegate=` repair applies.
        "sandbox_user_scope_unavailable" => (
            "The sandbox could not be limited: the systemd user scope is unavailable.",
            "無法限制沙盒：systemd 使用者範圍無法使用。",
            "Rerun `wefton setup`; when the manager refused the scope, the detail quotes its reason.",
            "請重新執行 `wefton setup`；若為管理員拒絕，詳細資訊會引述其原因。",
        ),
        "sandbox_seccomp_unavailable" => (
            "The sandbox could not be limited: the seccomp filter is unavailable.",
            "無法限制沙盒：seccomp 過濾器無法使用。",
            "Run where the kernel allows sealed memory files (memfd with sealing): not inside a container that blocks them. Then rerun `wefton setup`.",
            "請在核心允許密封記憶體檔（memfd 加 sealing）的環境執行：不要在封鎖此功能的容器內。然後重新執行 `wefton setup`。",
        ),
        "sandbox_core_dump_guard_off" => (
            "The host forbids core dumps (hard limit 0), so the sandbox keeps 0/0 and cannot arm its 1-byte no-dump guard: when the kernel pipes crashes to a program, a sandboxed crash still reaches that program.",
            "主機禁止核心轉儲（硬限制為 0），沙盒只能維持 0/0，無法啟用 1 位元組的防轉儲保護：當核心將當機資訊導向某個程式時，沙盒內的當機仍會送達該程式。",
            "Nothing to repair in wefton: only a higher hard core limit, set by the machine owner, lets the sandbox arm its guard. Rerun `wefton doctor` after the change.",
            "wefton 無需修復：只有機器擁有人調高核心轉儲的硬限制，沙盒才能啟用保護。變更後請重新執行 `wefton doctor`。",
        ),
        "pointer" => (
            "The data folder pointer file is broken.",
            "資料資料夾指標檔已損毀。",
            "Repair or delete the pointer file named in the report (usually ~/.config/wefton/config.json), or pass --data-dir, then rerun the command.",
            "請修復或刪除報告中指出的指標檔（通常是 ~/.config/wefton/config.json），或改用 --data-dir，然後重新執行指令。",
        ),
        "red_list_unavailable" => (
            "The list of protected host paths could not be built.",
            "無法建立受保護的主機路徑清單。",
            "Make /etc/passwd readable and HOME valid, then rerun `wefton setup`.",
            "請確認 /etc/passwd 可讀且 HOME 有效，然後重新執行 `wefton setup`。",
        ),
        "data_dir_mode" => (
            "The data directory is open to other users; it holds logins and audit data.",
            "資料目錄對其他使用者開放；其中存放登入與稽核資料。",
            "Run `chmod 700 <data dir>` and rerun `wefton setup`.",
            "請執行 `chmod 700 <資料目錄>`，然後重新執行 `wefton setup`。",
        ),
        "data_dir_parent" => (
            "A folder above the data directory can be changed by another user.",
            "資料目錄上層的某個目錄可被其他使用者更動。",
            "Keep the data directory where only you can change the folders above it, then rerun `wefton setup`.",
            "請將資料目錄放在上層目錄只有您能更動的位置，然後重新執行 `wefton setup`。",
        ),
        "data_dir_owner" => (
            "The data directory belongs to another user.",
            "資料目錄屬於其他使用者。",
            "Run `sudo chown -R \"$USER\" <data dir>` or pick a directory you own with --data-dir.",
            "請執行 `sudo chown -R \"$USER\" <資料目錄>`，或以 --data-dir 指定自己擁有的目錄。",
        ),
        "data_dir_unusable" => (
            "The data directory cannot be created or used.",
            "無法建立或使用資料目錄。",
            "Pick a writable location with --data-dir and rerun `wefton setup`.",
            "請以 --data-dir 指定可寫入的位置，然後重新執行 `wefton setup`。",
        ),
        "data_dir_windows_drive" => (
            "The data directory is on a Windows drive; its SQLite files must stay on the Linux side.",
            "資料目錄位於 Windows 磁碟機；其 SQLite 檔案必須留在 Linux 端。",
            "Pass a Linux-side --data-dir (for example ~/.local/share/wefton), move state there, and rerun `wefton setup`.",
            "請改用 Linux 端的 --data-dir（例如 ~/.local/share/wefton），把狀態搬過去，然後重新執行 `wefton setup`。",
        ),
        "sandbox_config_failed" => (
            "The sandbox configuration could not be written.",
            "無法寫入沙盒設定。",
            "Fix the error in the detail (usually a permission problem in the data directory) and rerun `wefton setup`.",
            "請修正詳細資訊中的錯誤（通常是資料目錄權限問題），然後重新執行 `wefton setup`。",
        ),
        "runtime_copy_unverified" => (
            "Setup could not verify the selected runtime.",
            "無法驗證所選的執行環境。",
            "Check the admission error and the signed list for this CLI, then rerun `wefton setup`.",
            "請檢查准入錯誤及此 CLI 的已簽署清單，然後重新執行 `wefton setup`。",
        ),
        "setup_use_defaults_missing" => (
            "Setup admitted the selected runtime but stopped: only --defaults is missing.",
            "設定已准入所選執行環境，但僅缺 --defaults 而停止。",
            "Rerun the setup command in the detail.",
            "請重新執行詳細資訊中的設定指令。",
        ),
        "sandbox_write_failed" => (
            "A process inside the sandbox cannot write to its own workspace.",
            "沙盒內的程序無法寫入自己的工作區。",
            "Check that the data directory is on a writable, non-noexec filesystem and rerun `wefton setup`.",
            "請確認資料目錄位於可寫入且未設 noexec 的檔案系統，然後重新執行 `wefton setup`。",
        ),
        "red_paths_readable" => (
            "A path on the protected list can be read from inside the sandbox.",
            "受保護清單上的路徑可從沙盒內讀取。",
            "Do not run turns until fixed: report the paths in the detail and check the host mount plan.",
            "修正前請勿執行任務：請回報詳細資訊中的路徑並檢查主機掛載計畫。",
        ),
        "shell_git_too_old" => (
            "git is too old for wefton (need 2.38 or newer).",
            "git 版本太舊，wefton 需要 2.38 以上版本。",
            "Update git to 2.38 or newer (Ubuntu 22.04: `sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git`) and rerun `wefton setup`.",
            "請將 git 更新到 2.38 以上版本（Ubuntu 22.04：`sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git`），然後重新執行 `wefton setup`。",
        ),
        "network_unreachable" => (
            "The sandbox cannot open an outbound network connection.",
            "沙盒無法建立對外網路連線。",
            "Check the machine's network, DNS and proxy settings, then rerun `wefton setup`.",
            "請檢查本機網路、DNS 與代理設定，然後重新執行 `wefton setup`。",
        ),
        "wsl1_unsupported" => (
            "This runs on WSL1, whose kernel cannot create the sandboxes wefton needs (no user namespaces); nothing here can run.",
            "此處執行的是 WSL1，其核心無法建立 wefton 所需的沙盒（沒有使用者命名空間）；此處無法執行任何功能。",
            "Upgrade this distro to WSL2. In Windows PowerShell run `wsl.exe --set-version <distro> 2` (list distro names with `wsl.exe -l -v`), then reopen the distro and rerun `wefton setup`.",
            "請將此發行版升級到 WSL2。在 Windows PowerShell 執行 `wsl.exe --set-version <distro> 2`（以 `wsl.exe -l -v` 列出發行版名稱），然後重新開啟發行版並重新執行 `wefton setup`。",
        ),
        "wsl_systemd_off" => (
            "systemd is off in this WSL distro, so sandbox limits cannot apply; every launch is refused, as on any Linux without systemd.",
            "此 WSL 發行版未啟用 systemd，因此無法套用沙盒限制；每次啟動都會被拒絕，與任何沒有 systemd 的 Linux 相同。",
            "Enable systemd: run `printf '[boot]\\nsystemd=true\\n' | sudo tee -a /etc/wsl.conf`, then in Windows PowerShell run `wsl.exe --shutdown`, reopen the distro and rerun `wefton setup`.",
            "請啟用 systemd：執行 `printf '[boot]\\nsystemd=true\\n' | sudo tee -a /etc/wsl.conf`，然後在 Windows PowerShell 執行 `wsl.exe --shutdown`，重新開啟發行版並重新執行 `wefton setup`。",
        ),
        "wsl_memory_low" => (
            "This WSL distro has little memory; sandbox launches default to 6 GB and may run out.",
            "此 WSL 發行版記憶體偏少；沙盒啟動預設需要 6 GB，可能會耗盡。",
            "Give WSL more memory: in %UserProfile%\\.wslconfig under [wsl2] set `memory=8GB`, then in Windows PowerShell run `wsl.exe --shutdown` and reopen the distro.",
            "請給 WSL 更多記憶體：在 %UserProfile%\\.wslconfig 的 [wsl2] 區段設定 `memory=8GB`，然後在 Windows PowerShell 執行 `wsl.exe --shutdown` 並重新開啟發行版。",
        ),
        "project_on_windows_drive" => (
            "The current directory is on a Windows drive; projects there work but every file access crosses into Windows.",
            "目前目錄位於 Windows 磁碟機；那裡的專案可用，但每次檔案存取都要跨進 Windows。",
            "For the fastest runs, keep projects on the Linux side, for example under your home directory.",
            "若要最快速度，請把專案放在 Linux 端，例如家目錄下。",
        ),
        "runtime_digest_unverified" => (
            "The registered executable's identity or digest could not be confirmed.",
            "無法確認已登記執行檔的身分或雜湊值。",
            "Check the executable against the signed runtime list before running setup again.",
            "請依已簽署清單確認執行檔，再重新執行 setup。",
        ),
        "runtime_registry_unavailable" | "runtime_binary_unavailable" => (
            "The registered runtime or its registry is unavailable.",
            "無法使用已登記的執行環境或其登錄檔。",
            "Check the executable and run setup again.",
            "請檢查執行檔，再重新執行 setup。",
        ),
        "vendor_sign_in" => (
            "No vendor sign-in was found for the runtime.",
            "找不到執行環境的供應商登入。",
            "Follow the runtime-specific instruction in the detail, then rerun `wefton setup`.",
            "請依照詳細資訊中的執行環境指示操作，然後重新執行 `wefton setup`。",
        ),
        _ => (
            "Unknown platform fault.",
            "未知的平台問題。",
            "Report the code and detail.",
            "請回報此代碼與詳細資訊。",
        ),
    };
    Text {
        cause_en: std::borrow::Cow::Borrowed(cause_en),
        cause_zh: std::borrow::Cow::Borrowed(cause_zh),
        fix_en: std::borrow::Cow::Borrowed(fix_en),
        fix_zh: std::borrow::Cow::Borrowed(fix_zh),
    }
}

/// The terminal normally shows the cause and the next wefton command.
/// An old Git needs the external upgrade before setup can succeed.
pub(crate) fn cause(code: &str, lang: &wefton_cli::cli_output::Language) -> String {
    let words = text(code);
    let cause = wefton_cli::ui_text::pick_lang(lang.clone(), &words.cause_en, &words.cause_zh);
    if code == "shell_git_too_old" {
        let fix = wefton_cli::ui_text::pick_lang(lang.clone(), &words.fix_en, &words.fix_zh);
        return format!("{cause} {fix}");
    }
    cause.to_owned()
}

/// Doctor's checks in one line each: every fault and human step as
/// its cause with the detail behind it, or the passed line. The header
/// and line shapes live ungated in [`crate::commands::doctor`] so the
/// Windows doctor shares them.
pub(crate) fn human_checks(
    faults: &[Item],
    steps: &[Item],
    lang: &wefton_cli::cli_output::Language,
) -> String {
    use crate::commands::doctor::{cause_line, checks_header};
    if faults.is_empty() && steps.is_empty() {
        return checks_header(0, lang);
    }
    let mut lines = vec![checks_header(faults.len() + steps.len(), lang)];
    for fault in faults.iter().chain(steps) {
        lines.push(cause_line(&cause(fault.code, lang), &fault.detail));
    }
    lines.join("\n")
}

/// The fix prose for a fault in one language: the next step on the
/// terminal when the fault has no repair command.
pub(crate) fn fix(
    code: &str,
    detail: &str,
    runtime: Option<&str>,
    lang: &wefton_cli::cli_output::Language,
) -> String {
    let words = text_for(code, detail, runtime);
    wefton_cli::ui_text::pick_lang(lang.clone(), &words.fix_en, &words.fix_zh).to_owned()
}

/// The user's own `<data dir>/red-list.txt` is the cause when the detail
/// names one of its reasons; its fix is in that file.
fn text_for(code: &str, detail: &str, runtime: Option<&str>) -> Text {
    if code == "sandbox_apparmor_profile_missing" {
        let cmd = apparmor_profile_command(bwrap_path_from_detail(detail));
        return Text {
            fix_en: std::borrow::Cow::Owned(format!(
                "Run `wefton doctor` to confirm. If AppArmor denies bwrap on Ubuntu 24.04+, use `{cmd}`, then rerun `wefton setup`."
            )),
            fix_zh: std::borrow::Cow::Owned(format!(
                "請執行 `wefton doctor` 確認。如果 Ubuntu 24.04 以上的 AppArmor 拒絕 bwrap，請執行 `{cmd}`，再重新執行 `wefton setup`。"
            )),
            ..text(code)
        };
    }
    if code == "sandbox_namespace_denied" {
        let bwrap = bwrap_path_from_detail(detail);
        let cmd = apparmor_profile_command(bwrap);
        return Text {
            fix_en: std::borrow::Cow::Owned(format!(
                "Ubuntu 24.04+ (persistent, opens only bwrap): `{cmd}` (on non-AppArmor kernels: `sudo sysctl -w kernel.unprivileged_userns_clone=1`), then rerun `wefton setup`."
            )),
            fix_zh: std::borrow::Cow::Owned(format!(
                "Ubuntu 24.04 以上（重開機仍有效，僅開放 bwrap）：`{cmd}`（非 AppArmor 核心：`sudo sysctl -w kernel.unprivileged_userns_clone=1`），然後重新執行 `wefton setup`。"
            )),
            ..text(code)
        };
    }
    if code == "red_list_unavailable"
        && let Some((fix_en, fix_zh)) = red_list_file_fix(detail)
    {
        return Text {
            fix_en: std::borrow::Cow::Borrowed(fix_en),
            fix_zh: std::borrow::Cow::Borrowed(fix_zh),
            ..text(code)
        };
    }
    if code == "vendor_sign_in" && runtime == Some("google.agy") {
        return Text {
            cause_en: "Antigravity sign-in is not proven yet.".into(),
            cause_zh: "Antigravity 登入狀態尚未驗證可用。".into(),
            fix_en: "Run a turn with Antigravity or run `wefton login agy`.".into(),
            fix_zh: "請以 Antigravity 執行一回合，或執行 `wefton login agy`。".into(),
        };
    }
    // One fault, one repair: the fix prose names the same drop-in
    // commands as the machine report, from the same function, and only
    // when that repair applies. A refused scope names no cure: the
    // detail already quotes the manager's own reason.
    if code == "sandbox_user_scope_unavailable" {
        if scope_delegate_repair_applies(detail) {
            let commands = user_scope_delegate_commands();
            return Text {
                cause_en: "The sandbox could not be limited: the systemd user scope is unavailable."
                    .into(),
                cause_zh: "無法限制沙盒：systemd 使用者範圍無法使用。".into(),
                fix_en: format!(
                    "Delegate the cpu controller to your login session with `{}` then `{}`, log out fully and back in (or reboot), and rerun `wefton setup`.",
                    commands[0], commands[1]
                )
                .into(),
                fix_zh: format!(
                    "請以 `{}` 寫入附加設定檔，再執行 `{}`，將 cpu 控制器委派給您的登入工作階段，完全登出後重新登入（或重新開機），然後重新執行 `wefton setup`。",
                    commands[0], commands[1]
                )
                .into(),
            };
        }
        if detail.contains("systemd said:") {
            return Text {
                cause_en: "The sandbox could not be limited: the systemd user scope is unavailable."
                    .into(),
                cause_zh: "無法限制沙盒：systemd 使用者範圍無法使用。".into(),
                fix_en: "systemd refused the user scope; the detail quotes its reason (`systemd said: ...`). That reason is not missing delegation, so no `Delegate=` change applies: address the quoted reason, then rerun `wefton setup`."
                    .into(),
                fix_zh: "systemd 拒絕了使用者範圍；詳細資訊引述了其原因（`systemd said: ...`）。該原因並非缺少委派，因此不需 `Delegate=` 變更：請處理引述的原因，然後重新執行 `wefton setup`。"
                    .into(),
            };
        }
        return Text {
            cause_en: "The sandbox could not be limited: the systemd user scope is unavailable."
                .into(),
            cause_zh: "無法限制沙盒：systemd 使用者範圍無法使用。".into(),
            fix_en: "The user scope stayed unavailable, and the login session does not lack delegated memory or pids, so no `Delegate=` change applies. See the detail, then rerun `wefton setup`."
                .into(),
            fix_zh: "使用者範圍仍無法使用，且此登入工作階段並未缺少委派的 memory 或 pids，因此不需 `Delegate=` 變更。請查看詳細資訊，然後重新執行 `wefton setup`。"
                .into(),
        };
    }
    text(code)
}

/// Advice for a problem in the user's red-list.txt. Only a detail that names
/// a line points at a line; the others concern the file as a whole.
fn red_list_file_fix(detail: &str) -> Option<(&'static str, &'static str)> {
    let reason = detail.split_once(':').map_or(detail, |(reason, _)| reason);
    let names_line = detail.contains("red-list.txt line ");
    Some(match reason {
        "red_list_extension_too_large" => (
            "red-list.txt in the data directory is too large: it may hold at most 256 lines and 64 KiB. Remove entries you no longer need, then rerun `wefton setup`.",
            "資料目錄中的 red-list.txt 太大：最多 256 行、64 KiB。請刪除不再需要的項目，然後重新執行 `wefton setup`。",
        ),
        "red_list_extension_unreadable" => (
            "red-list.txt in the data directory could not be read. Make it a regular file (not a link or a folder) that you can read, or delete it, then rerun `wefton setup`.",
            "無法讀取資料目錄中的 red-list.txt。請將它改為你可讀取的一般檔案（不是連結或資料夾），或刪除它，然後重新執行 `wefton setup`。",
        ),
        "red_list_extension_invalid" | "red_list_core_exception" if names_line => (
            "Fix or remove the line named in the detail in red-list.txt in the data directory, then rerun `wefton setup`.",
            "請修正或刪除資料目錄中 red-list.txt 裡詳細資訊指出的那一行，然後重新執行 `wefton setup`。",
        ),
        "red_list_extension_invalid" | "red_list_core_exception" => (
            "red-list.txt in the data directory could not be used. Check it against the documented format, or delete it, then rerun `wefton setup`.",
            "無法使用資料目錄中的 red-list.txt。請依文件說明的格式檢查，或刪除它，然後重新執行 `wefton setup`。",
        ),
        _ => return None,
    })
}

impl Item {
    pub(crate) fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            runtime: None,
        }
    }

    /// The sign-in steps of one runtime.
    pub(crate) fn sign_in(runtime: &str, steps: &str) -> Self {
        Self {
            code: "vendor_sign_in",
            detail: format!("{runtime}: {steps}"),
            runtime: Some(runtime.to_owned()),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let text = text_for(self.code, &self.detail, self.runtime.as_deref());
        let mut out = json!({
            "code": self.code,
            "detail": self.detail,
            "cause": {"en": text.cause_en, "zh-TW": text.cause_zh},
            "fix": {"en": text.fix_en, "zh-TW": text.fix_zh},
        });
        // The machine report carries the same repair the terminal prints,
        // so an agent hands the whole command to its person.
        if let Some(fix) = repair(self.code, &self.detail, self.runtime.as_deref()) {
            out["repair"] = json!({
                "commands": fix.commands,
                "passwordOnce": fix.password_once,
                "changes": {"en": fix.changes_en, "zh-TW": fix.changes_zh},
                "then": {"en": fix.then_en, "zh-TW": fix.then_zh},
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Command-position references only: backticked `` `wefton <cmd>` `` or
    /// followed by flags, punctuation or end of text. Bare prose such as
    /// "wefton admits no runtime" is not a command reference.
    fn wefton_words(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for marker in ["wefton ", "wefton.cmd "] {
            let mut rest = text;
            while let Some(i) = rest.find(marker) {
                let before = rest[..i].chars().next_back();
                let after = &rest[i + marker.len()..];
                let word: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                    .collect();
                let tail = &after[word.len()..];
                let commanded = before == Some('`')
                    || tail.is_empty()
                    || tail.starts_with(" -")
                    || tail.starts_with(" /")
                    || tail
                        .chars()
                        .next()
                        .is_some_and(|c| !c.is_ascii_alphabetic() && c != ' ');
                if !word.is_empty() && commanded {
                    out.push(word);
                }
                rest = after;
            }
        }
        out
    }

    /// Every platform-fault Fix names a real installed command.
    /// Harvested through the production catalog [`Item::to_json`], not the
    /// source text, so a stale command in any arm fails this test.
    #[test]
    fn fix_commands_name_real_commands() {
        let valid: Vec<String> = crate::installed_command_handlers(stub, stub)
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .chain(["version".to_owned(), "batch".to_owned()])
            .collect();
        let mut words = Vec::new();
        for code in ALL_CODES {
            let json = Item::new(code, "probe").to_json();
            for lang in ["en", "zh-TW"] {
                let fix = json["fix"][lang].as_str().unwrap_or("");
                words.extend(wefton_words(fix));
            }
        }
        assert!(
            words.iter().any(|w| w == "setup"),
            "harvest missed the platform fixes"
        );
        for word in &words {
            assert!(
                valid.iter().any(|v| v == word),
                "platform Fix names unknown command `wefton {word}` (valid: {valid:?})"
            );
        }
    }

    fn stub(
        _argv: &[String],
        _context: &wefton_feature_ports::commands::GlobalContext,
        _out: &mut dyn std::io::Write,
    ) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        Ok(wefton_cli::cli_output::ExitCode::Success)
    }

    #[test]
    fn git_faults_name_what_is_missing_and_the_repair() {
        for (code, cause_en, cause_zh) in [
            ("shell_git_missing", "git is not installed", "沒有安裝 git"),
            ("shell_git_too_old", "too old", "太舊"),
        ] {
            let json = Item::new(code, "probe").to_json();
            let cause = json["cause"]["en"].as_str().unwrap_or("");
            assert!(
                cause.contains(cause_en),
                "{code} cause names the gap: {cause}"
            );
            let cause_zh_rendered = json["cause"]["zh-TW"].as_str().unwrap_or("");
            assert!(
                cause_zh_rendered.contains(cause_zh),
                "{code} cause is bilingual: {cause_zh_rendered}"
            );
            for lang in ["en", "zh-TW"] {
                let fix = json["fix"][lang].as_str().unwrap_or("");
                assert!(
                    fix.contains("sudo apt update && sudo apt install")
                        && fix.contains("wefton setup"),
                    "{code} fix names the repair: {fix}"
                );
            }
        }
    }

    // A problem in the user's red-list.txt is fixed in that file, not in
    // /etc/passwd or HOME. Only a detail that names a line gets advice about
    // a line; problems with the file as a whole say what to do with the file.
    #[test]
    fn red_list_file_problem_points_at_red_list_file() {
        use wefton_isolation_backends::red_list_rules::{MAX_EXTENSION_BYTES, MAX_EXTENSION_LINES};
        let fix = |detail: &str| {
            let json = Item::new("red_list_unavailable", detail).to_json();
            let en = json["fix"]["en"].as_str().unwrap().to_owned();
            let zh = json["fix"]["zh-TW"].as_str().unwrap().to_owned();
            for text in [&en, &zh] {
                assert!(text.contains("red-list.txt"), "{detail}: {text}");
                assert!(!text.contains("/etc/passwd"), "{detail}: {text}");
            }
            (en, zh)
        };
        for detail in [
            "red_list_extension_invalid: red-list.txt line 1 is invalid. red-list.txt 第 1 行無效。",
            "red_list_core_exception: red-list.txt line 2 is invalid. red-list.txt 第 2 行無效。",
        ] {
            let (en, zh) = fix(detail);
            assert!(en.contains("the line named in the detail"), "{en}");
            assert!(zh.contains("那一行"), "{zh}");
        }
        let unreadable = fix(
            "red_list_extension_unreadable: Linux red list unavailable. 無法載入 Linux 隔離路徑清單。",
        );
        let too_large = [
            "red_list_extension_too_large: Linux red list unavailable. 無法載入 Linux 隔離路徑清單。",
            "red_list_extension_too_large: red-list.txt line 257 is invalid. red-list.txt 第 257 行無效。",
        ]
        .map(fix);
        let unnamed = fix(
            "red_list_extension_invalid: Linux red list unavailable. 無法載入 Linux 隔離路徑清單。",
        );
        for (en, zh) in too_large.iter().chain([&unreadable, &unnamed]) {
            assert!(!en.contains("line named"), "{en}");
            assert!(!zh.contains("那一行"), "{zh}");
        }
        assert!(unreadable.0.contains("regular file"), "{}", unreadable.0);
        assert!(unreadable.1.contains("一般檔案"), "{}", unreadable.1);
        let lines = MAX_EXTENSION_LINES.to_string();
        let kib = format!("{} KiB", MAX_EXTENSION_BYTES / 1024);
        for (en, zh) in &too_large {
            assert!(en.contains(&lines) && en.contains(&kib), "{en}");
            assert!(zh.contains(&lines) && zh.contains(&kib), "{zh}");
        }
        let other = Item::new("red_list_unavailable", "host inventory unavailable").to_json();
        assert!(other["fix"]["en"].as_str().unwrap().contains("/etc/passwd"));
    }

    // With no runtime selected the detail is a status, not a runtime's steps;
    // the fix must then say how to get those steps.
    #[test]
    fn generic_sign_in_step_names_wefton_setup_without_placeholders() {
        for detail in ["sign-in front status 3", "no runtime login found"] {
            let json = Item::new("vendor_sign_in", detail).to_json();
            for lang in ["en", "zh-TW"] {
                let fix = json["fix"][lang].as_str().unwrap();
                assert!(fix.contains("`wefton setup`"), "{lang}: {fix}");
                assert!(!fix.contains('<') && !fix.contains('>'), "{lang}: {fix}");
            }
        }
        let specific = Item::sign_in(
            "openai.codex",
            "Install the codex CLI or run `wefton setup fetch --runtime openai.codex`.",
        )
        .to_json();
        assert!(
            specific["fix"]["en"]
                .as_str()
                .unwrap()
                .contains("runtime-specific instruction in the detail")
        );
    }

    /// One fault, one repair. The failed model sync
    /// names the one repair command, like the setup `models` step and the
    /// `dispatch_no_model` refusal do.
    #[test]
    fn model_sync_failure_names_the_one_repair_command() {
        let repair = crate::app_entry::model_sync_repair::command();
        let json = Item::new("model_sync_failed", "probe").to_json();
        for lang in ["en", "zh-TW"] {
            let fix = json["fix"][lang].as_str().unwrap_or("");
            assert!(
                fix.contains(&format!("`{repair}`")),
                "{lang} fix names `{repair}`: {fix}"
            );
        }
    }

    #[test]
    fn sandbox_namespace_denied_prints_persistent_apparmor_profile_for_found_bwrap() {
        let json = Item::new(
            "sandbox_namespace_denied",
            "bwrap=/usr/local/bin/bwrap; setting up uid map: Permission denied",
        )
        .to_json();
        for lang in ["en", "zh-TW"] {
            let fix = json["fix"][lang].as_str().unwrap();
            assert!(
                fix.contains("profile bwrap /usr/local/bin/bwrap flags=(unconfined)"),
                "{lang}: {fix}"
            );
            assert!(fix.contains("userns,"), "{lang}: {fix}");
            assert!(
                fix.contains("sudo tee /etc/apparmor.d/bwrap"),
                "{lang}: {fix}"
            );
            assert!(
                fix.contains("sudo apparmor_parser -r /etc/apparmor.d/bwrap"),
                "{lang}: {fix}"
            );
            assert!(
                !fix.contains("apparmor_restrict_unprivileged_userns=0"),
                "{lang}: {fix}"
            );
        }
        // Unsafe or missing bwrap detail falls back to /usr/bin/bwrap.
        assert_eq!(
            bwrap_path_from_detail("bwrap=/bin/bwrap; rm -rf /"),
            "/bin/bwrap"
        );
        assert_eq!(
            bwrap_path_from_detail("bwrap=/bin/bw'rap; x"),
            "/usr/bin/bwrap"
        );
        assert_eq!(
            bwrap_path_from_detail("permission denied"),
            "/usr/bin/bwrap"
        );
    }

    #[test]
    fn every_code_has_both_languages() {
        for code in [
            "bwrap_missing",
            "sandbox_namespace_denied",
            "sandbox_apparmor_profile_missing",
            "sandbox_core_dump_guard_off",
            "sandbox_launch_failed",
            "sandbox_probe_timeout",
            "sandbox_probe_garbled",
            "sandbox_user_scope_unavailable",
            "sandbox_seccomp_unavailable",
            "red_list_unavailable",
            "data_dir_mode",
            "data_dir_parent",
            "data_dir_owner",
            "data_dir_unusable",
            "data_dir_windows_drive",
            "sandbox_config_failed",
            "runtime_copy_unverified",
            "runtime_digest_unverified",
            "runtime_registry_unavailable",
            "runtime_binary_unavailable",
            "model_sync_failed",
            "sandbox_write_failed",
            "red_paths_readable",
            "shell_git_failed",
            "shell_git_missing",
            "shell_git_too_old",
            "network_unreachable",
            "wsl1_unsupported",
            "wsl_systemd_off",
            "wsl_memory_low",
            "project_on_windows_drive",
            "vendor_sign_in",
            "setup_use_defaults_missing",
            "pointer",
        ] {
            let json = Item::new(code, "x").to_json();
            for key in ["cause", "fix"] {
                for lang in ["en", "zh-TW"] {
                    let line = json[key][lang].as_str().unwrap();
                    assert!(
                        !line.is_empty() && line != "Unknown platform fault.",
                        "{code}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_code_has_its_own_text_on_the_terminal() {
        // No platform fault may exist without its own text: the terminal
        // cause of every code the platform check can name is never the
        // unknown-fault line, in either language.
        use wefton_cli::cli_output::Language;
        for code in [
            "bwrap_missing",
            "sandbox_namespace_denied",
            "sandbox_apparmor_profile_missing",
            "sandbox_core_dump_guard_off",
            "sandbox_launch_failed",
            "sandbox_probe_timeout",
            "sandbox_probe_garbled",
            "sandbox_user_scope_unavailable",
            "sandbox_seccomp_unavailable",
            "red_list_unavailable",
            "data_dir_mode",
            "data_dir_parent",
            "data_dir_owner",
            "data_dir_unusable",
            "data_dir_windows_drive",
            "sandbox_config_failed",
            "runtime_copy_unverified",
            "runtime_digest_unverified",
            "runtime_registry_unavailable",
            "runtime_binary_unavailable",
            "model_sync_failed",
            "sandbox_write_failed",
            "red_paths_readable",
            "shell_git_failed",
            "shell_git_missing",
            "shell_git_too_old",
            "network_unreachable",
            "wsl1_unsupported",
            "wsl_systemd_off",
            "wsl_memory_low",
            "project_on_windows_drive",
            "vendor_sign_in",
            "setup_use_defaults_missing",
            "pointer",
        ] {
            for lang in [Language::En, Language::ZhTw] {
                let line = cause(code, &lang);
                assert!(
                    !line.is_empty()
                        && line != "Unknown platform fault."
                        && line != "未知的平台問題。",
                    "{code} has its own terminal text"
                );
            }
        }
    }

    #[test]
    fn user_scope_fault_names_the_cure() {
        // `Delegate=` cannot be set with `systemctl set-property`
        // (systemd refuses the property), so the cure is a drop-in file
        // for user@.service plus a daemon reload, then a full sign-out
        // and sign-in. The terminal, the machine report and both
        // troubleshooting pages carry these same commands. The cure is
        // named only when it applies: an explicitly demanded CPU share
        // is one such case, whatever the host delegates.
        let json = Item::new(
            "sandbox_user_scope_unavailable",
            "sandbox_user_scope_unavailable: explicit cpu.total could not be verified in the systemd user slice",
        )
        .to_json();
        assert!(
            json.get("repair").is_some(),
            "the machine report carries the cure"
        );
        let commands = user_scope_delegate_commands();
        assert_eq!(commands.len(), 2);
        assert!(
            commands[0].contains("user@.service.d/delegate.conf")
                && commands[0].contains("Delegate=cpu cpuset io memory pids")
                && commands[1] == "sudo systemctl daemon-reload",
            "the cure writes the drop-in and reloads: {commands:?}"
        );
        assert!(
            !commands
                .iter()
                .any(|command| command.contains("set-property")),
            "no set-property: systemd refuses Delegate= there: {commands:?}"
        );
        for lang in ["en", "zh-TW"] {
            let fix = json["fix"][lang].as_str().unwrap();
            for command in &commands {
                assert!(
                    fix.contains(command),
                    "{lang} fix names the whole command: {fix}"
                );
            }
            assert!(!fix.contains("set-property"), "{lang}: {fix}");
        }
        let reported: Vec<&str> = json["repair"]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(reported, commands, "the report carries the cure");
        let cause = json["cause"]["en"].as_str().unwrap();
        assert!(
            cause.contains("user scope"),
            "the cause names the scope: {cause}"
        );
    }

    /// A healthy controllers file under the test-only override, so the
    /// host's own delegation never decides the test. The override goes
    /// away with the directory, on every path.
    struct PlantedControllers {
        _dir: tempfile::TempDir,
    }

    impl PlantedControllers {
        #[allow(unsafe_code)]
        fn healthy() -> Self {
            use std::os::unix::fs::MetadataExt;
            let dir = tempfile::tempdir().unwrap();
            let uid = MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
            let service = dir
                .path()
                .join(format!("user.slice/user-{uid}.slice/user@{uid}.service"));
            std::fs::create_dir_all(&service).unwrap();
            std::fs::write(service.join("cgroup.controllers"), "cpuset cpu memory pids").unwrap();
            // SAFETY: nextest isolates tests in separate processes.
            unsafe {
                std::env::set_var("WEFTON_TEST_CGROUP_ROOT", dir.path());
            }
            Self { _dir: dir }
        }
    }

    impl Drop for PlantedControllers {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: nextest isolates tests in separate processes.
            unsafe {
                std::env::remove_var("WEFTON_TEST_CGROUP_ROOT");
            }
        }
    }

    #[test]
    fn refused_user_scope_names_no_delegation_cure() {
        // A scope the manager refused for its own reason is not a
        // delegation problem: the report quotes the reason and prescribes
        // no system change. The planted delegation is healthy, so the
        // refusal detail alone decides (no explicit CPU demand in it).
        let _planted = PlantedControllers::healthy();
        let detail = "the sandbox could not be limited: sandbox_user_scope_unavailable: systemd user scope or delegated cgroup controllers unavailable; systemd said: Unknown assignment: TasksMax=128 / 無法限制沙盒";
        let json = Item::new("sandbox_user_scope_unavailable", detail).to_json();
        assert!(
            json.get("repair").is_none(),
            "no cure for a refusal: {json}"
        );
        let text = json.to_string();
        assert!(
            !text.contains("delegate.conf"),
            "no drop-in is named: {text}"
        );
        assert!(
            text.contains("systemd said: Unknown assignment: TasksMax=128"),
            "the manager's line survives: {text}"
        );
        for lang in ["en", "zh-TW"] {
            let fix = json["fix"][lang].as_str().unwrap();
            assert!(
                !fix.is_empty() && !fix.contains("delegate.conf"),
                "{lang} fix names no cure: {fix}"
            );
        }
    }

    /// Every repair command the terminal can print, with a plain detail,
    /// a hostile detail, and the details that fill paths and names.
    fn all_repair_commands() -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut push = |code: &str, detail: &str, runtime: Option<&str>| {
            if let Some(fix) = repair(code, detail, runtime) {
                for command in fix.commands {
                    out.push((code.to_owned(), command));
                }
            }
        };
        for code in ALL_CODES {
            push(code, "probe", None);
        }
        push(
            "sandbox_namespace_denied",
            "bwrap=/usr/bin/bwrap; setting up uid map: Permission denied",
            None,
        );
        push("sandbox_namespace_denied", "bwrap=/bin/x'; rm -rf /", None);
        push(
            "sandbox_apparmor_profile_missing",
            "bwrap=/usr/local/bin/bwrap; denied",
            None,
        );
        // The `Delegate=` repair is gated on its evidence; an explicitly
        // demanded CPU share is evidence on every host, so the drop-in
        // commands stay in the parsed set everywhere.
        push(
            "sandbox_user_scope_unavailable",
            "sandbox_user_scope_unavailable: explicit cpu.total could not be verified in the systemd user slice",
            None,
        );
        push(
            "data_dir_mode",
            "/home/alice/.local/share/wefton has mode 0o755",
            None,
        );
        push(
            "data_dir_owner",
            "/home/alice/.local/share/wefton is owned by uid 99",
            None,
        );
        push("wsl1_unsupported", "wsl1 (distro Ubuntu)", None);
        push(
            "setup_use_defaults_missing",
            "missing: useDefaults; rerun: wefton setup --runtime openai.codex --defaults --confirm",
            None,
        );
        push("vendor_sign_in", "probe", Some("google.agy"));
        out
    }

    /// An unquoted `NAME=value` word after the command word, followed
    /// by a bare word, means the value was split into extra arguments
    /// (`... Delegate=cpu cpuset ...` fails as `Not an assignment:
    /// cpuset`). Leading `FOO=bar` environment prefixes and quoted
    /// values (the whole printf format of the drop-in repair) pass.
    fn split_assignment(command: &str) -> Option<String> {
        /// One shell word: its text and whether it is an unquoted
        /// `NAME=value` assignment. An `=` counts only when seen outside
        /// quotes with a variable name before it.
        fn word(chars: &[char], index: &mut usize) -> (String, bool) {
            let mut single = false;
            let mut double = false;
            let mut escaped = false;
            let mut name_only = true;
            let mut assignment = false;
            let mut text = String::new();
            while *index < chars.len() {
                let char = chars[*index];
                if escaped {
                    escaped = false;
                    name_only = false;
                } else if single {
                    if char == '\'' {
                        single = false;
                    }
                } else if char == '\\' {
                    escaped = true;
                } else if char == '\'' {
                    single = true;
                } else if char == '"' {
                    double = !double;
                } else if !double
                    && (char.is_whitespace() || matches!(char, '|' | '&' | ';' | '<' | '>'))
                {
                    break;
                } else if !double && char == '=' {
                    if name_only {
                        assignment = true;
                    }
                    name_only = false;
                } else if !char.is_ascii_alphanumeric() && char != '_' {
                    name_only = false;
                }
                text.push(char);
                *index += 1;
            }
            (text, assignment)
        }
        let chars: Vec<char> = command.chars().collect();
        let mut index = 0;
        // Words of the current pipeline segment; a segment ends at
        // `|`, `&` or `;` (`<`/`>` redirections carry no command).
        let mut segment: Vec<(String, bool)> = Vec::new();
        let check = |segment: &[(String, bool)]| {
            let command_at = segment.iter().position(|(_, assignment)| !assignment)?;
            for (at, (_, assignment)) in segment.iter().enumerate() {
                if *assignment && at > command_at && at + 1 < segment.len() {
                    return Some(segment[at + 1].0.clone());
                }
            }
            None
        };
        while index < chars.len() {
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
            if index >= chars.len() {
                break;
            }
            if matches!(chars[index], '|' | '&' | ';') {
                if let Some(split) = check(&segment) {
                    return Some(split);
                }
                segment.clear();
                index += 1;
                continue;
            }
            if matches!(chars[index], '<' | '>') {
                index += 1;
                continue;
            }
            segment.push(word(&chars, &mut index));
        }
        check(&segment)
    }

    #[test]
    fn repair_commands_carry_no_split_assignment() {
        // The set-property cure failed exactly this way: `Delegate=cpu
        // cpuset io memory pids` split into five arguments.
        assert_eq!(
            split_assignment(
                "sudo systemctl set-property user@$(id -u).service Delegate=cpu cpuset io memory pids"
            ),
            Some("cpuset".to_owned())
        );
        assert_eq!(split_assignment("FOO=bar command --flag"), None);
        assert_eq!(
            split_assignment(
                "printf '[Service]\\nDelegate=cpu cpuset io memory pids\\n' | sudo tee f"
            ),
            None
        );
        let commands = all_repair_commands();
        assert!(
            commands.len() >= 12,
            "the harvest covers every repair: {commands:?}"
        );
        for (code, command) in &commands {
            assert_eq!(
                split_assignment(command),
                None,
                "{code} repair splits an assignment: {command}"
            );
        }
    }

    /// Every printed repair command parses under `sh -n`, so a pasted
    /// copy runs instead of failing on its shape. Placeholders the
    /// person fills (`<data dir>`, `<distro>`) are filled first: the
    /// shape as pasted is what must parse.
    #[cfg(target_os = "linux")]
    #[test]
    fn repair_commands_parse_under_sh() {
        use std::io::Write as _;
        use std::process::Stdio;
        let commands = all_repair_commands();
        assert!(
            commands.len() >= 12,
            "the harvest covers every repair: {commands:?}"
        );
        for (code, command) in &commands {
            let filled = command
                .replace("<data dir>", "/tmp/wefton-data-dir")
                .replace("<distro>", "Ubuntu");
            let mut child = std::process::Command::new("sh")
                .arg("-n")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("sh runs on Linux");
            child
                .stdin
                .take()
                .expect("sh takes stdin")
                .write_all(filled.as_bytes())
                .expect("the command is short");
            let output = child.wait_with_output().expect("sh answers");
            assert!(
                output.status.success(),
                "{code} repair does not parse: {command}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    /// The use-defaults repair takes the command whole: the bare
    /// command the setup flow puts in the detail, or the command after
    /// `"rerun: "`. Anything else (including a non-wefton rerun) has no
    /// repair.
    #[test]
    fn use_defaults_repair_takes_the_command_whole() {
        let rerun = "wefton setup --runtime openai.codex --defaults --confirm";
        for detail in [
            rerun.to_owned(),
            format!("  {rerun}  "),
            format!("missing: useDefaults; rerun: {rerun}"),
        ] {
            let fix = repair("setup_use_defaults_missing", &detail, None)
                .unwrap_or_else(|| panic!("{detail} has a repair"));
            assert_eq!(fix.commands, [rerun]);
        }
        for detail in [
            "probe",
            "missing: useDefaults; rerun: rm -rf /",
            "missing: useDefaults; rerun: ",
            "wefton",
            "",
        ] {
            assert!(
                repair("setup_use_defaults_missing", detail, None).is_none(),
                "{detail} has no repair"
            );
        }
    }

    /// Both troubleshooting pages carry the same drop-in cure as the
    /// repair, never the refused set-property line.
    #[test]
    fn troubleshooting_pages_carry_the_drop_in_cure() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
        for name in ["troubleshooting.md", "troubleshooting.zh-TW.md"] {
            let page = std::fs::read_to_string(root.join(name))
                .unwrap_or_else(|_| panic!("{name} is beside the workspace"));
            for command in user_scope_delegate_commands() {
                assert!(
                    page.contains(&command),
                    "{name} carries the whole command: {command}"
                );
            }
            assert!(
                !page.contains("set-property"),
                "{name} names no refused set-property cure"
            );
        }
    }
}
