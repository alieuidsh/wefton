# agent 能讀到什麼、連到哪裡

[English](sandbox.md)

本頁說的是 Linux，包括 WSL2 裡的 Linux。wefton 讓它啟動的每個 agent 都在 bubblewrap 沙盒裡執行。廠商程式自己的詢問和沙盒在裡面是關閉的，因為真正的邊界是 wefton 的沙盒。

## 檔案

- 做事和審查的 AI 通常各用一份副本。直接在原始儲存庫工作的 AI 能改動 `.git`。用自己的權限執行程式前，先讀過修改內容。沿用工作目錄前請看 [Git 和檔案系統的限制](security-model.zh-TW.md)。
- 工作者、審查者和研究者唯讀看到的有：系統資料夾（`/etc` 只有程式需要的部分）、這個專案、它用到的工具，以及你用 `wefton home open <路徑>` 開放的內容。專案和你開放的內容位於 `/host` 底下。
- 常見的機密會隱藏：SSH 金鑰、雲端登入、其他廠商程式的登入資料，以及受保護位置裡的 `.env` 檔。受保護的範圍包括專案、資料目錄、開放的資料夾和指定的位置。
- 這台電腦的其他內容都不在沙盒裡：沒有別的專案、別的家目錄，也沒有別的磁碟。agent 缺少檔案時會把路徑告訴主控，再用 `wefton home open` 加進來。[更多開放路徑的說明](home-tools.zh-TW.md#開放路徑)。
- 每個回合開始時，wefton 會搜尋專案和開放的資料夾，隱藏其中的機密、socket 和管道。agent 執行期間，你的程式才在那裡建立的東西，在它的下一個回合之前都看得到。
- 派工員（只負責分派工作的 agent）只看得到自己的派工資料夾，而且是唯讀。
- 每個沙盒都有自己的 `/dev/shm`（私有的 tmpfs，不是主機的），所以使用共享記憶體的程式（例如 Python multiprocessing）可以跑；回合結束它就消失。

## 哪些資料可能傳出去

模型廠商會收到 AI 送出的提示詞，其中可能包含程式碼，以及你用 `wefton home open` 開放給 AI 唯讀的檔案內容。連網時，AI 程式自己的登入資料也可能傳出去。

另請參閱 [Muse 的貢獻模式](usage.zh-TW.md#muse-的貢獻模式)和[內建瀏覽器的測試帳號](browser.md#正體中文)。

## agent 自己的登入資料

agent 需要它那個程式的登入資料才能工作，所以這份檔案在它的沙盒裡是讀得到的，agent 啟動的任何東西也讀得到。網路開放時，它也可能被送出去，例如 agent 被網頁或安裝的套件騙了。如果你懷疑發生過，請執行 `wefton login logout <tool>`（並在廠商端撤銷工作階段），再用 `wefton login <tool>` 重新登入。

wefton 在每個資料目錄下擁有自己的登入存放區：`<data_dir>/logins/<vendor>/`（資料夾 `0700`、檔案 `0600`）。它絕不讀取、複製、搬移或連結你終端機的登入檔（`~/.codex`、`~/.config/muse`、`~/.grok`、`~/.copilot`、`~/.gemini`）；`<data_dir>/logins/` 和你終端機的登入資料夾都會對 agent 沙盒、備份與索引隱藏。要登出 wefton 的登入，請執行 `wefton login logout <tool>`。

每個廠商的存放區只有一把鎖（`<data_dir>/locks/login-<vendor>.lock`）與一個狀態機（`SignedIn`、`Renewing`、`SignInNeeded`）：

- **Codex（`openai.codex`）**：一律加上 `-c cli_auth_credentials_store=file`，讓憑證留在 `<data_dir>/logins/openai.codex/auth.json` 而非系統 keyring。每個席位只拿到移除 refresh token 的私人副本；更新在沙盒外、回合開始前（同一份被拒登入最多一次）與長回合期間執行，再從外部推入執行中的席位。
- **Muse（`meta.muse`）、Grok（`xai.grok`）、Copilot（`github.copilot`）**：每個席位各拿到登入檔的私人副本，多個席位可同時執行回合、不必等待。執行中席位的檔案絕不會被更動。每幾秒（回合結束時、當機後下次啟動時亦然），wefton 只有在短暫鎖定下同時符合以下條件才會把席位檔案交回存放區：存放區仍是當初交給該席位的位元組、席位位元組與之不同、且為該廠商的完整格式；其餘一律靜靜丟棄。兩次更新同時發生時，以第一次更新為準；不比較任何時間。無法確認是不是原來那個帳號。因其他席位更新而過期的回合會以存放區現有的副本再試一次；只有真正失效的登入才會等您處理（`sign_in_required`）。
- **Antigravity（`google.agy`）**：將 `GEMINI_HOME` 指向 `<data_dir>/logins/google.agy/` 並設定 `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`，讓權杖留在檔案而非系統 keyring。透過 `wefton login agy` 登入時，會使用該資料夾下獨立的家目錄，不會動到您自己的 `~/.gemini`。

廠商拒絕登入時，受影響的工作會進入保留狀態（`sign_in_required`）並發出一則通知，指明要執行的 `wefton login <tool>`；重新登入後，保留的工作會自動繼續。

## 沙盒外的 agent

在主機上用你的 shell 執行、又沒有 wefton 席位的 agent，擁有和你一樣的權利：它會通過每一項只限人員的檢查（還原、更新、設定、金鑰、核准、專案搬移、解除安裝、登入、只限人員的設定），因為 wefton 分不出它和你。因此主控在席位上工作，其他 agent 一律在沙盒裡工作。

## 網路

預設是 `full`：agent 和這台電腦共用網路。它連得到網際網路、在 `127.0.0.1` 上等待連線的服務（資料庫、notebook 伺服器、本機模型伺服器），也連得到你網路裡的其他裝置，例如路由器或 NAS。wefton 不會過濾這些連線。訂閱方案需要連網。

在 Linux 6.12 以前的核心上，它還連得到桌面工作階段的抽象 Unix socket，例如 X 伺服器。從 6.12 起 wefton 會擋住。有這個情況時，`wefton doctor` 會告訴你。

## 限制網路

另一個選擇是 `none`：完全沒有網路。要在把 Git 專案加進 wefton 之前就選好；已開啟的專案，你或 lead 可以用 `wefton project limits set sandbox.network=none --project <id> --actor <actor>` 為之後的回合更改（改回來用 `=full`）。執行中的回合維持原本的網路。worker 不能更改。`wefton status` 與 `wefton doctor` 會在 `projectNetworks` 下顯示每個專案的網路。

1. `wefton setup --no-project`
2. 在 `~/.local/share/wefton/sandbox.json` 裡，把 `"network": "full"` 改成 `"network": "none"`。之後開啟的每個專案都會套用。
3. 在專案裡執行：`wefton project open --actor human:<you>`

`wefton settings show --project <id>` 的 `project.sandbox` 那一行會顯示專案的網路設定。

這樣就不能用的有：Codex、Muse、agy、Grok 和 Copilot，因為它們的模型在網路上；下載套件；瀏覽器；需要網路的工具伺服器。能用的是搭配 [API 金鑰](api-routes.zh-TW.md)的 `pi`。它不管怎麼設定都沒有網路，只能透過 wefton 連到自己的模型。

目前還不能只開放指定的位址；專案若這樣設定會被拒絕。

## 隱藏更多路徑

把路徑寫進資料目錄裡的 `red-list.txt`（`~/.local/share/wefton/red-list.txt`），一行一筆：

```
# 一個資料夾和裡面所有內容
/home/you/private
~/notes/clients
# 任何位置、叫這個名稱的檔案或資料夾
customer-data.csv
```

- 每筆可以是絕對路徑、`~/` 底下的路徑、以環境變數開頭的路徑（例如 `$HOME/`），或在任何位置都比對的單一名稱。可以用 `*`、`?` 和 `**`，`{a,b}` 可比對任一選項；不接受 `[`、`]`、`\`、`.` 和 `..`。以 `#` 開頭的行是註解。
- 以 `!` 開頭的行，可以讓路徑不受內建寬鬆規則（`*.pem`、`*.key`、`*.asc`、`.env.*`）限制，但不能排除核心清單。
- 檔案最多 256 行、64 KiB。這份清單也會讓這些檔案不進入程式碼索引。
- 改完後執行 `wefton doctor`。它會說檢查了多少個受保護的路徑，並指出無效的是第幾行。

## wefton 自己的 git 指令

在 Linux 上，wefton 自己的 git 指令凡是操作儲存庫一律在 bubblewrap 沙盒中執行，bubblewrap 無法啟動時即拒絕執行，因此儲存庫的 hooks、filters 與 helper 程式絕不會直接在這台電腦上執行。
