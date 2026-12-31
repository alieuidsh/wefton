# 在 Windows 上使用 wefton

[English](windows.md)

請在 WSL2（Windows 內建的 Linux）裡使用 wefton。Windows 原生版之後才會推出。

## 在 WSL2 裡安裝

請把專案放在 Linux 的檔案系統裡。如果 `/mnt/c` 上的專案有受保護的檔案，wefton 會拒絕開啟專案。

1. 在 Windows 11 的 PowerShell 執行 `wsl --install -d Ubuntu-24.04`。Windows 可能需要重新啟動。
2. 在 PowerShell 執行 `wsl.exe -l -v`，確認 Ubuntu 的 VERSION 是 2。
3. 打開 Ubuntu。接下來所有指令都在 Ubuntu 裡輸入：先執行 `sudo apt update && sudo apt install bubblewrap`，再照 [README](../README.zh-TW.md) 的 Linux 步驟做。

如果還缺別的，例如 systemd 或記憶體，`wefton setup` 和 `wefton doctor` 會指出來，並印出要執行的指令。不支援 WSL1。

## 先知道比較好

- 專案請放在 Linux 資料夾，例如 `~/projects`，不要放在 `/mnt/c` 或 `/mnt/d`：Windows 磁碟上的檔案操作可能慢上好幾倍，大小寫和權限的行為也不同。在 Windows 檔案總管開啟 `\\wsl.localhost\Ubuntu-24.04\home\<your-ubuntu-user>\projects`（換成你的 Ubuntu 使用者名稱）。
- 資料目錄一定要在 Linux 這邊（`~/.local/share/wefton`）。放在 Windows 磁碟機會被拒絕，因為 SQLite 檔案不能放在那裡。
- 你的 coding agent 也可以在 Windows 上執行，從那邊帶專案：`wefton setup --machine` 會印出 `wslLeader` 區塊，裡面有指令和可以直接貼上的 MCP 設定。預設提供主控的具型別工具。工具的路徑請用 Linux 寫法（`/mnt/c/...`）；磁碟機有掛載時，`C:\...` 會自動轉換，否則會被拒絕並告訴你 Linux 路徑。
- 沙盒的保護和一般 Linux 一樣。agent 不能啟動 Windows 程式，也看不到 Windows 磁碟機，只看得到專案自己的工作資料夾。[agent 能讀到什麼、連到哪裡](sandbox.zh-TW.md)。
- 請在 Ubuntu 裡執行 `wefton login <tool>` 為 wefton 登入；wefton 會把自己的登入放在 `<data_dir>/logins/<vendor>/`（`0700`/`0600`），和你終端機的登入分開。登出請執行 `wefton login logout <tool>`。在 WSL 中，`wefton login codex`、`wefton login grok` 和 `wefton login copilot` 會使用驗證碼登入；若瀏覽器沒有開啟，請照廠商程式的指示操作。其他程式會執行自己的登入方式。
- 關閉視窗不一定會停止 WSL；但若 WSL 停止，執行器和執行中的 agent 也會停止；Windows 睡眠時工作會暫停。Ubuntu 再次啟動並登入後，若 `runner.start_at_login` 已啟用（預設啟用），setup 安裝的 systemd 使用者服務會執行 `wefton runner resume`，重新啟動設為執行的專案。這不保證中斷的回合會從原處繼續。`wefton doctor` 會顯示登入前是否能繼續執行。wefton 不會讓 WSL 保持喚醒，也不會把它關掉。
- 沙盒啟動的預設記憶體為 6 GB；WSL 記憶體偏少時，`wefton doctor` 會提醒。磁碟用量依工作而異。

## Windows 原生版：尚未推出

目前沒有可以下載的 Windows 原生版，也沒有安裝程式。以下說明原始碼目前在 Windows 上的行為，給自行建置的人參考。

- Windows x86_64，支援 Windows 11，不支援 Windows 10。完整隔離功能需要 Windows 11 版本達到 MXC ProcessContainer 門檻（24H2 26100.9278／25H2 26200.9278／26H2 26300.9550／26H1 28000.2804）；較舊的 Windows 11 版本改用空間內轉送。wefton 在已登入的使用者工作階段中執行，不是系統服務。

Windows 的沙盒以 restricted token 為基礎，MXC ProcessContainer 為選用（AppContainer 已否決，不作為備援）。Grok Build 與 GitHub Copilot CLI 在主機上執行，只有它們的工具在空間內執行。那裡不能使用 `pi` 和 agy。

### 首次設定

```
wefton setup
```

它會建立資料目錄（預設為 `%LOCALAPPDATA%\wefton\data`，或用 `--data-dir <路徑>` 指定）及其上方缺少的資料夾，只有你、SYSTEM 與 Administrators 可以存取，並完成初始化，再以英文與正體中文列出已選擇的程式是否就緒。它不會搜尋或啟動你安裝的程式。加上 `--json` 可輸出一行機器可讀的結果。請選擇使用者設定檔下的資料目錄：若某個資料夾可被其他帳號刪除、重新命名或變更權限，wefton 會拒絕，並指出是哪個資料夾、哪個帳號與哪些權限。Windows 所定義格式的 App 套件或 App 功能 SID（`S-1-15-2-...`、`S-1-15-3-...`）項目本身不授予任何權限，不列入計算。用 `wefton setup --runtime openai.codex` 選擇 Codex。每選一家供應商，wefton 就會下載最新核准版本（約 190 到 410 MB），並在執行前驗證發行版本。

核准執行環境前請先執行 `wefton setup`：若資料目錄尚未由 `wefton setup` 建立，核准會被拒絕並指出該指令。Codex 請以 `wefton login codex` 登入；`--login-volume`、`--login-file` 與 `--login-not-before` 是 Linux 的 setup 旗標，Windows 的 setup 會拒絕它們並指出該指令。

```
wefton sandbox setup
```

每個資料目錄在第一次啟動代理前執行一次。之後每個代理都以自己的受限、低完整性 token 執行，位於有自己桌面的 job 中；它只能寫入自己的 worktree 與資料目錄下自己的空間，紅名單上的物件在它執行期間對它隱藏。這個 token 沒有網路邊界，所以在 Windows 上專案的網路原則必須是 `full`；`none` 與允許清單原則會在開啟專案時、以及啟動前再次被拒絕。`wefton doctor` 會檢查存取項目與紅名單帳本，`wefton sandbox revoke --all` 會移除 wefton 寫入的所有存取項目。


### 代理能讀取與連線的範圍

Windows 的網路只接受 `full`，會拒絕 `none` 與允許清單。

Windows 上的檔案：代理只能寫入自己的 worktree 與自己的空間，紅名單對它隱藏，但它的受限權杖可讀取 `Users` 群組可讀的所有內容。派工員在自己的派工包資料夾中工作，但權杖不會縮小它可讀的範圍；這需要應用程式容器，預定在之後的版本加入。
