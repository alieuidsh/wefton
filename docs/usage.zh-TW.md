# 方案用量怎麼計算

[English](usage.md)

`wefton usage status` 顯示目前知道的用量，`wefton usage report` 顯示用了多少。

## 供應商的每週額度用盡時

當回合回報可辨識的配額錯誤時，受影響的執行環境配額池和配額群組會暫停。`wefton usage status` 顯示已知的用量窗口、使用百分比和重設時間；缺少的讀數維持未知。配額錯誤本身不會提供使用百分比。

`wefton runner status` 顯示配額暫停、配額池與群組，以及暫停到何時。預設群組的暫停影響整個配額池；指定模型的暫停影響該群組。其他可用的配額池和群組可以繼續。已知的重設時間一到，暫停便會到期，執行器可以不經重新啟動而繼續等待中的工作。無法確定重設時間時，程式可能先短暫暫停，再重試。

狀態列會提供 `wefton runtime-hold clear --pool <id> --group <id> --actor human:<name>`，讓你提前解除暫停。清除前請確認顯示的配額池和群組。

## 快取輸入

`wefton usage report --group-by runtime` 和 `--group-by project` 顯示記錄的輸入與快取輸入 token。缺少的數字維持未知，不會當成零。JSON 報告提供 `cache_read_tokens`。

這些是每回合的 token 用量，與下方的方案額度讀值分開。最佳化工具的加權分數對直接使用 Codex 的快取輸入部分採用快取讀取權重；未回報的快取寫入數量在 token 明細中仍為未知。

## 用量如何影響派工

- 讀到的方案用量在一小時內有效，之後某次讀取失敗也一樣。以回合自己回報的數字為先。
- CLI 會回答自己用量的執行環境，讀值過舊時會在封閉沙盒中再問一次，沙盒裡只有唯讀的登入檔：Codex 在回合之外詢問；Grok、Antigravity 和 Copilot 在回合之間詢問。其他 CLI 依回合回報的數字。
- 讀取失敗會重試：間隔 1、2、5、10、15 分鐘，之後每 15 分鐘；等待期間沒有任何工作會被卡住。`usage` 和 `doctor` 會顯示某廠商從何時起讀不到，以及原因。
- 讀取方案用量失敗且未設每日回合上限時，工作照常進行。每段無法讀取的期間會通知主控一次，`wefton usage status` 也會顯示沒有每日上限。CLI 回報方案用完或被限速時，配額池仍可暫停到它指明的時間。
- Grok 的 `payAsYouGo.mode` 為 `unlimited` 只表示未設定每月上限：`usage` 會如實說明，不會警告，也不會因此暫停回合。Copilot 的超額只會回報為方案用盡後允許與否，不會說成已經花了錢。
- 只有你設定了每日回合數才會限制：`wefton project limits set usage.fallback_turns_per_day=<n> --project <id> --actor <actor>`。到八成會通知；到上限時，該配額池等到本地午夜或讀得到用量為止。
- 配速（為了讓方案撐過整個週期而暫緩工作）要你開啟才生效：`wefton project limits set 'usage.pacing={"enabled":true}' --project <id> --actor <actor>`。沒人會被問這個；用到額度的 70% 之後，會提醒主控檢查這項設定一次。

## 各個程式能讀到什麼

| 程式 | 能讀到什麼 | 何時 | 到上限時 |
|---|---|---|---|
| Codex | 已用百分比與重設時間（5 小時、每週） | 由回合回報；讀值過舊時在回合之外再問 | 配額池等到重設時間 |
| Muse | 已用百分比與重設時間（短窗口、每週） | 由回合回報 | 配額池等到重設時間 |
| Grok | 方案、週期、已用百分比、重設時間、用多少付多少 | 在回合之間 | 配額池等到重設時間 |
| Antigravity | 每組模型的剩餘量與重設時間（5 小時、每週） | 在回合之間 | 只有該組模型的回合等待 |
| Copilot | premium requests 已用量、重設時間、是否允許超額使用 | 在回合之間 | 配額池等到重設時間 |
| pi | 讀不到：程式不提供 | — | 工作照常；它自己拒絕時暫停 |

一組模型只會暫停它列出的模型的回合。沒有任何一組列出、或超過一組列出的模型，不會被暫停，`usage status` 會說明。回合的模型屬於哪個配額池，依執行環境資料判定；即時讀值附帶的模型清單優先。回覆中讀不懂的部分不會暫停任何工作；狀態會列出配額池與欄位名稱。回合的行為也各不相同：只有 Codex（及有宣告 steering 的 ACP 程式）能把訊息送進進行中的回合，其他廠商由 wefton 在其下一回合送達；Antigravity 在回合之間不保留對話；縮短過長對話只支援 Codex 和 Muse。

## Muse 的貢獻模式

wefton 在 Linux 和 WSL2 啟動 Muse 時會加上 `--contributor-mode off`，關閉這次執行的貢獻模式。這次的提示詞和回覆不會透過這項計畫提供給 Meta 訓練模型。這個設定只適用於該計畫，其他資料用途請查閱各家廠商的服務條款。

## 配額池暫停與額外用量

廠商的錯誤通道可能提供配額重設時間或重試時間。回合若只回覆短文，而且沒有呼叫工具、修改檔案或建立 commit，wefton 會重新查詢用量，確認配額池是否真的拒絕了回合。若配額仍有餘量，或無法取得讀值，wefton 會保留原本的回覆。

原因不明的失敗不會暫停配額池。請求中斷時，只有該請求會依排程重試。廠商的速率限制可能讓受影響的配額池暫時等候。廠商因配額用盡而拒絕請求，或用量讀值達 100% 時，wefton 會分別暫停每一項用盡的配額。例如，共用帳戶的配額重設後，其他模型就能開始工作，個別配額仍用盡的模型則繼續等候。每項暫停都在各自的重設時間結束。若廠商未提供重設時間，暫時等候最長五分鐘。若最新讀值顯示該項配額的所有窗口都至少剩下 5%，而且符合設定的保留額度，就能提早解除暫停。

用 `wefton runner status` 查詢配額池和群組。要解除該項暫停，請執行 `wefton runtime-hold clear --pool <runtime> --group <group> --actor human:<name>`。解除暫停不會重試請求。加上 `--project <id>` 還會放寬該專案中此配額池的配速限制，即使沒有解除任何暫停也會生效。預設放寬六小時，可用 `--for` 指定時長。

方案使用達 100% 時，該配額池會等到重設。若要允許額外用量，須由本人執行 `wefton project limits set usage.extra_spend_cents=<上限> --project <id> --actor human:<name>`，預設為零。wefton 會在啟動額外工作前查核廠商最新回報的 `usedCents`。金額達上限或無法取得讀值時，配額池會暫停。此上限以廠商回報的總額為準，在回合啟動前查核。已啟動的回合仍可能增加總額。

Grok 的 `unlimited` 表示額外用量沒有月度上限，只適用於已購買的點數，程式不回報點數餘額。Copilot 可回報是否允許超額使用，但不提供 Wefton 查核上限所需的已用金額。

## 任務成果成本

`wefton task show <task-id> --project <id> --actor <actor>`、`wefton usage` 和 `wefton usage report --group-by task` 會顯示已記錄的回合數與加權 token 成本。分數為輸入 token，加上 1.25 倍的快取寫入、0.1 倍的快取讀取，以及 5 倍的輸出 token。必要數字缺少或只有估計值時，分數會顯示 `not known`（未知）。直接使用 Codex 時，輸入已包含快取寫入，因此算分不需要另有未回報的寫入數量。回合紀錄只指定一個任務時，才會計入該任務的分數。若要隱藏分數，請在專案限制中設定 `tokensave.cost_scoring=disabled`。一個任務預設可用 20 次模型呼叫，Token 不設限；預算用盡時派工會以 `dispatch_budget_exhausted` 拒絕，本人可用 `wefton settings set task_budget '{"max_model_calls":40}' --project <id> --actor <actor>` 調高。
