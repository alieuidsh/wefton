# 登入社群 ACP 執行環境

社群程式仍在實驗中。Agent Client Protocol（ACP）是 wefton 跟第三方 AI 程式收發任務和答覆的通訊協定。請自行確認程式來源。

[English](community-runtime.md)

在 Linux 上加入有登入目錄的社群執行環境後，請用 `wefton runtime community list` 查詢完整 ID。將下例的 `unverified.demo` 和 `human:alex` 換成執行環境 ID 和你的人類操作者識別碼。

```sh
wefton runtime community login --runtime unverified.demo --actor human:alex
```

wefton 會驗證已核准的執行檔和隨附檔案，再於 Bubblewrap 沙盒內執行 CLI 的 `login` 子命令。請依終端機提示操作。沙盒無法連網。若 CLI 需要連線登入，請使用下方的匯入功能。可執行 `wefton status` 查看登入狀態。部分 CLI 要等到開啟工作階段時才能確認登入是否成功。

社群 manifest 可設定 `launch.sandboxed_args`（插入位置與參數）；只有在 Linux 沙盒內執行的回合才會加上這些參數，目錄探測或非沙盒開啟不會。

每個社群執行環境都能讀寫自己的 `<資料目錄>/logins/community/<執行環境 ID>/`。Wefton 在 Linux 上以 `0700` 權限建立此目錄。在沙盒內，設定檔指定的目錄（例如 `~/.demo`）和 `/auth` 都指向這個專用目錄。主機家目錄中的同名路徑與它分開。內建執行環境沿用原本的登入路徑。目前 Windows 無法啟動社群執行環境。

使用 `wefton runtime community remove` 移除執行環境時，wefton 會刪除其專用登入目錄。重新加入相同 ID 時，登入目錄是空的。原本的匯入來源目錄會保留。

## 加入時你確認的內容

只有本人能用 `--accept-unverified` 加入社群執行環境，代理不行。wefton 與供應商都沒有檢查過這個程式。它在專案裡擔任角色時：

- 可以讀取專案、專案用到的工具、你為它開放的檔案與資料夾（`wefton home open`），以及這台電腦的系統資料夾。這台電腦的其他內容都不在它的沙盒裡；`/tmp` 是它自己的一份，保護清單在專案與你開放的內容裡仍然有效。
- 使用專案的網路；除非你把專案網路設為 `none`，否則是完整網路。它能把讀到的內容送出去，也能連到本機上的伺服器。在完整網路下，這是指本機 loopback 伺服器；在核心無法隔離抽象 socket 的電腦上，還包括桌面、工作階段匯流排等同一使用者的其他抽象 socket 服務（Linux 6.12 以上會隔離；`wefton doctor` 的 `sharedNetwork.abstractSocketScope` 顯示這台電腦的狀態）。
- 在專案中只能寫入自己的工作區。
- 除了工作，也可以審查，但僅供參考：社群程式的審查結論永不滿足必要審查；在 `require` 審查政策下會直接被拒絕。

這項確認綁定程式的雜湊與版本。程式變更後，重新加入之前不會啟動。在有這項確認之前建立的加入紀錄仍可啟動無網路的回合，只有完整網路會要求重新確認。`wefton runtime community list` 與 `wefton doctor` 會顯示 `network: project` 或 `network: none`。專案網路為 `none` 時，所有角色都離線。

## 匯入現有登入資料

若已在 Wefton 外登入，可明確指定要複製的登入專用目錄。請先檢查內容。**未經驗證的執行環境可以讀取所有匯入的檔案。**

```sh
wefton runtime community login --runtime unverified.demo --actor human:alex --import "$HOME/.demo"
```

匯入時只複製一般檔案，不執行 CLI。主機上的原始檔案會保留，之後的變更也不會自動同步。匯入會取代專用目錄最上層的同名一般檔案，不會合併已存在的子目錄。上限為 256 個項目、總計 16 MiB、目錄深度 16 層。系統拒絕連結（含硬連結）、特殊檔案、保留路徑，以及內建規則或本機 `red-list.txt` 禁止的路徑。請使用只含所需檔案的專用目錄。

若在推出專用目錄前就已加入執行環境，啟動時會停止並顯示登入命令。請執行該命令，或依上述方式明確匯入。Wefton 不會自動搬移主機的登入資料。
