# 疑難排解

[English](troubleshooting.md)

根據 `wefton doctor` 或 `wefton setup` 輸出中的錯誤代碼決定下一步。兩個指令都會把修復方式印成下一步：可直接複製的完整指令、它需要的東西（輸入一次密碼）與影響範圍，最後再執行 `wefton setup`。沒有先做這個步驟就重跑同一個指令不會改變任何事。

| 錯誤代碼 | 處理方式 |
| --- | --- |
| `shell_git_too_old` | wefton 支援 Ubuntu 22.04、24.04 和 26.04（x86_64），三版都從頭裝過。22.04 內建的 Git 2.34 太舊，實測用的是 Git 2.56。使用 22.04 時，請先執行 `sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git`，再執行 `wefton setup`。 |
| `bwrap_missing` | 安裝 bubblewrap 套件（`sudo apt update && sudo apt install bubblewrap`），確認 `PATH` 找得到它，再執行 `wefton setup`。 |
| `sandbox_namespace_denied` | 執行印出的指令（只需輸入一次密碼，且只允許 bubblewrap 建立使用者命名空間），然後重新執行 `wefton setup`。 |
| `sandbox_user_scope_unavailable` | 登入工作階段沒有可用的 systemd 使用者範圍（常見原因：沒有 `cpu` 控制器，例如 Ubuntu 22.04）。請執行 `sudo mkdir -p /etc/systemd/system/user@.service.d && printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf`，再執行 `sudo systemctl daemon-reload`，完全登出後重新登入（或重新開機），然後重新執行 `wefton setup`。沒有 `cpu` 控制器時，沙盒仍會以記憶體與行程限制繼續執行，並說明一次。 |
| `sandbox_seccomp_unavailable` | 請在核心允許密封記憶體檔的環境執行（不要在封鎖此功能的容器內），然後重新執行 `wefton setup`。 |
| `sandbox_apparmor_profile_missing` | 在 Ubuntu 24.04 以上：為 bwrap 設定永久 AppArmor 設定檔以允許使用者命名空間（執行 `wefton doctor` 取得指令），再執行 `wefton setup`。 |
| `sandbox_launch_failed` | 修正詳細資訊指出的掛載或權限問題，再執行 `wefton setup`。 |
| `data_dir_mode` | 對指名的資料夾執行 `chmod 700 <data-dir>`，再執行 `wefton setup`。 |
| `data_dir_parent` | 選擇一個資料夾，確保只有你能更動它的上層目錄。 |
| `data_dir_unusable` | 以 `--data-dir <data-dir>` 指定可寫入的位置，再執行 `wefton setup`。 |

設定報告和唯讀診斷方式請見[設定詳情](settings.zh-TW.md#setup)。
