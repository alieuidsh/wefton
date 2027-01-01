# 設定的詳細說明

[English](settings.md)

預設值不合用時才需要看這一頁。以下都是 Linux 上的行為。

`optimize.mode` (`auto`, `propose`, `off`) — 本版在所有模式下都只分析審查結果並提供建議，所選模式會保留至後續版本。

在 Linux 上，`setup` 的 `--candidate-probe` 選項 可依據隨附且仍有效的已簽署執行階段清單檢查候選程式。探測不會核准程式。

## 環境變數

下表每個開關都從處理程序的環境讀取。只給測試用的開關
（`WEFTON_TEST_*`、canary 植入、測試量測、移交 kill/stop 勾子、原生函
式庫路徑覆寫）在 release 版中沒有作用；安裝好的執行檔連它們的名字都
沒有。

| 變數 | 意義 |
|---|---|
| `WEFTON_DATA_DIR` | 資料夾（完整順序見下文）。 |
| `WEFTON_LANG` | `en` 或 `zh-TW`（`zh_TW` 也算）；否則看系統語系。 |
| `WEFTON_PROJECT`、`WEFTON_PROJECT_ID` | 預設專案；`WEFTON_PROJECT` 優先。 |
| `WEFTON_ACTOR` | 終端機預設值只接受 `human:<name>`。要以主控身分執行時，請取消設定此變數，並在支援的指令加上 `--actor agent:<agent-id>`。 |
| `WEFTON_SKILLS_DIR` | skills 的來源；否則依各 runtime 而定。 |
| `WEFTON_API_KEY` | gateway 金鑰。 |
| `WEFTON_RUNNER_AUTO_START=0` | 執行器關閉；排入工作的指令會說明。 |
| `WEFTON_CANARY_CONNECT` | setup/doctor canary 要連的 `host:port`，取代 vendor API（離線主機、測試用）。 |
| `WEFTON_MCP_MAX_CALLS` | 每個 `wefton mcp` 工作階段的工具呼叫上限。 |
| `WEFTON_RUNTIME_LIST_URL` | 簽過名的 runtime 清單改從這裡來（[說明](runtime-list-signing.zh-TW.md)）。 |
| `WEFTON_HOME_TOOLS_MAX_ROW_MB`、`WEFTON_HOME_TOOLS_MAX_STORE_MB` | 家工具的上限（[說明](home-tools.zh-TW.md)）。 |
| `WEFTON_WATCHDOG_ALERT_HOOK` | watchdog 收到警報時執行的指令，警報從 stdin 傳入。 |
| `WEFTON_WORKTREE` | agent 工具用的 worktree（或用 `--worktree`）。 |

## Setup

用 `wefton setup --runtime <id>` 選擇供應商，例如 `openai.codex`。每選一家，wefton 就會將最新核准版本（約 190 到 410 MB）下載到資料目錄下的 `runtimes/fetched/<id>/`。再次執行 setup 時，已驗證的同一版本會直接沿用。wefton 不會到 PATH、家目錄或常用安裝位置搜尋供應商程式。即使平常已登入，也要另外執行 `wefton login codex` 這類指令。用自己的瀏覽器開啟印出的連結。wefton 另外保存每一家的登入資料，不動原本程式的家目錄。

離線或使用公司鏡像時，請用 `wefton setup --runtime <id> --runtime-binary <path>` 指定程式。維護時只回報你指定的程式版本，不會更動檔案。自動更新只套用到 wefton 自己下載的副本。

設定只問兩個問題。第一，你用哪些廠商程式：只下載你選的。`pi` 以「你自己的 API 金鑰，按使用付費」列在同一張清單裡，選它就是同意使用 API 金鑰，不再另問，只有本人能說好。第二，要不要下載語意搜尋用的模型（約 360 MB，含圖片和聲音最多約 900 MB）。你同意之前不會下載任何部分，不會在背景下載，第一次使用知識庫時也不會。不回答就用關鍵字搜尋。之後執行 `wefton settings set search.meaning on --actor human:<name>` 會讓下次建索引時下載模型。

- `wefton setup --json` 會回答 `steps[]`（`step`、`ok`、`detail`）、`platform_faults` 和 `human_steps`。隨時可以再執行一次，它會從停下的地方繼續。加上 `--no-project` 就不處理專案。
- `wefton doctor --no-canary` 只檢查電腦，不更改任何東西。不加 `--no-canary` 時，還會啟動一個測試沙盒（最多 60 秒）。
- `wefton setup fetch --runtime <id>` 從 wefton 審查過的清單下載廠商程式，解開前先檢查，再放進資料目錄。多個 id 用逗號隔開。每個程式最多等 15 分鐘。全部完成時結束碼是 0，有一個失敗是 1，指令寫錯是 2。
- `wefton setup fetch --check` 回報已安裝程式與審查清單的比對結果，不下載任何東西。要下載並核准程式，請執行 `wefton setup fetch --runtime <id>`。
- 要自己指定程式檔：`wefton setup --runtime <id> --runtime-binary <path> --actor <actor>`。wefton 會先檢查廠商的發行檔才執行，檢查不了的一律拒絕。
- 錯誤的格式是 `{"ok":false,"code":"...","reason":"...","message":"...","messageZh":"..."}`。
- 要用別的資料目錄：設定 `WEFTON_DATA_DIR`，或在支援的指令加上 `--data-dir <path>`。例如 `wefton version --json` 不接受這個選項。

## 查看與修改設定

- `wefton settings show --project <id>` 每項設定印一行：目前的值、來源和可用的值。
- `wefton settings set <key> <value> --project <id> --actor <actor>` 修改一項專案設定。專案限制也可以用 `wefton project limits set <key>=<value> --project <id> --actor <actor>` 修改。
- `search.meaning` 和 Linux 的 `runner.start_at_login` 適用於整個 wefton 資料夾。例如，`wefton settings set search.meaning off --actor human:<name>` 會停用語意搜尋。

## 模型

- `wefton models list` 列出各程式的模型和思考強度。setup 和維護作業會更新這份清單。
- `wefton agent set-model <agent> --model <model> --effort <effort> --project <id> --actor <actor>` 修改一個 agent。
- 大致的選法：派工員要快又便宜，工作者用中到高，審查者比工作者高一級，研究者要能上網、上下文要長。

## 背景的 runner

runner 負責啟動 agent 的每個回合。下一個排入工作的指令（`agent ask`、`dispatch launch`、`review assign`、`agent resume`）會啟動它，並印出一行說明。如果啟動失敗，工作仍然留在佇列，那一行會說怎麼手動啟動：`wefton runner start --project <id>`。

10 分鐘沒有工作，它就會自己停止。還沒觸發的提醒會讓它繼續執行（`runner.alert_first_minutes`，預設 15）。

| 設定 | 作用 |
|---|---|
| `runner.idle_exit_minutes` | 1 到 1440，預設 10 |
| `runner.stay_resident=true` | 不會自己停止 |
| `runner.auto_start=false` | 指令不會啟動它；環境變數 `WEFTON_RUNNER_AUTO_START=0` 效果相同 |

`host-service serve` 在 10 分鐘沒有連線，且專案的回合、結算、清理與排隊寫入都已完成後停止。加上 `--idle-ms 0` 就會一直執行。由監督程式管理時請用 `Restart=on-failure`，這樣正常停止後就不會再被拉起來。

在 Linux 上，`host-service stop` 子指令使用 `--project` 指定專案。它會停止接收新回合，並給未完成的工作最多 30 秒。到期時若仍有工作，指令會列出這些工作。以 `host-service supervise` 或 `host-service serve --resume-stop-intent` 重新啟動服務，即可從磁碟繼續復原。系統的暫停通知可能給予更短的期限。

## 給你自己 agent 的技能

`wefton setup --operation skills` 會列出可安裝指南的技能資料夾。若清單中沒有合適的目標，請在執行這兩個指令前將 `WEFTON_SKILLS_DIR` 設為技能資料夾的絕對路徑。

`wefton setup --operation skills-copy --target <dir> --confirmed` 會在所選目標下建立四個同層資料夾，分別是 `wefton/`、`wefton-leader/`、`wefton-dispatch/` 和 `wefton-handover/`。設定程式會保留現有的指南。要安裝新副本，請改選清單中的其他目標。你的 agent 從下一個工作階段開始看得到指南，在那之前請用 `wefton guide`。

## API 金鑰

`pi` 請看 [API 路由](api-routes.zh-TW.md)。其他程式的金鑰，也可以由本人在自己的終端機放進 Linux 核心的金鑰圈；金鑰請放在沒有匯出的 shell 變數裡：

`printf %s "$key" | wefton setup --operation api-paste --runtime <id>`

`wefton setup --operation api-status --runtime <id>` 會說金鑰在不在。電腦重新開機後金鑰圈會清空，最後一個工作階段結束時也可能清空；這時請再貼一次。`storageUnavailable` 表示無法存取金鑰圈。
