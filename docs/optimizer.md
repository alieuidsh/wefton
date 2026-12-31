# Measuring task quality

The optimizer acts on first reviews. It never schedules a background scan. It is on for every project without any file: `wefton optimize status --project <id>` counts the first reviews, says how many are missing before it can judge (8), and then names the most common cause of failures. A failure whose class has no name (`other`) is never that cause. Each project has separate code and specification counts.

In unconfigured projects, status JSON reports recurring failure classes in `observed_cause`. When check-related findings account for a majority of the failures in the review window, `cause` is `"gate"` and suggests adding an automated check. Comparing models calls for evaluating them on comparable work.

Paired tests are not active in this version. No setting is changed, no model is called and no tokens are spent.

In every mode this release only analyzes reviews and offers advice. It saves your mode for a future release. Set the preference with `wefton settings set optimize.mode off --project <id> --actor human:<name>` (or `propose`, `auto`).

最佳化功能依初審結果運作，不會定期掃描。每個專案不需任何檔案即開啟：`wefton optimize status --project <id>` 計算初審件數，顯示還差幾件才能判斷（8 件），之後列出未通過的最常見原因。沒有類別名稱（`other`）的未通過項目不會被當成共同原因。程式碼與規格分開計算。

未設定的專案會在狀態 JSON 的 `observed_cause` 欄位顯示反覆出現的失敗類別。若審查期間超過半數失敗與自動檢查有關，`cause` 欄位會顯示 `"gate"`，表示建議在審查前加入自動檢查。比較模型時，需要讓模型處理可比較的工作。

本版本尚未啟用成對測試：不會變更任何設定，不呼叫模型，也不耗用 token。

本版在所有模式下都只分析審查結果並提供建議，所選模式會保留至後續版本。設定方式為 `wefton settings set optimize.mode off --project <id> --actor human:<name>`（或 `propose`、`auto`）。

## Controls

Use the project and data directory you already work with. Add `--unit spec` for specifications. The default is code. A verdict a reviewer gives on its own is noticed by the runner. The status command accepts `--json`. A person or the current project lead can change these controls. Both can leave a `human` reason in history, so that label cannot identify who acted.

請沿用現有專案與資料目錄。預設處理程式碼，規格請加上 `--unit spec`。審查者自行回覆的審查結果由執行器讀取。狀態查詢支援 `--json`。本人或持有有效權限的專案主控都能調整設定。兩者的紀錄都可能寫 `human`，無法據此辨認操作者。

```text
wefton optimize configure --project <id> --actor human:<name> --file policy.json
wefton optimize status --project <id> --json
wefton optimize stop --project <id> --actor human:<name>
wefton optimize resume --project <id> --actor human:<name>
wefton optimize release --project <id> --actor human:<name>
```

Stop retains the active performance settings. Resume re-enables measurement. Release clears a quality freeze or an audit hold. Check the review evidence before releasing a hold. Reconfiguring the reviewer or changing the baseline starts a new comparison. Reducing the token limits alone preserves the running comparison.

停止時會保留生效的設定。繼續後會重新開始測量。解除暫停可清除品質凍結或稽核暫停，請先確認審查證據。重新設定審查者或基準會開始新的比較。單獨下調 token 額度會保留現有比較。

## Policy file

The published program cannot make experiment turns yet. A policy file written with `configure` records settings; its paired tests run only in test builds.

公開版本尚無法執行實驗回合。以 `configure` 寫入的政策檔只記錄設定，成對測試僅在測試版本執行。

Supply the allowed catalog in the policy file. Order each effort list from lowest to highest. Larger tiers mean stronger models. The highest-tier eligible entry from a different vendor is pinned for audits unless a person supplies an eligible `audit` selection. The optional `skill_file` is the brief skill whose content hash determines when to stop rewriting. Paths should be absolute.

在政策檔提供已核准的目錄，推理強度依低至高排列。較高等級代表較強的模型。除非使用者在 `audit` 指定合格項目，系統會固定選用不同供應商中等級最高的合格項目進行稽核。選用欄位 `skill_file` 指向工作說明技能，內容雜湊變更後即停止改寫。建議使用絕對路徑。

```json
{
  "catalog": [
    {"model":"engineer","vendor":"one","runtime":"local","pool":"shared","tier":1,"efforts":["low","high"]},
    {"model":"review","vendor":"two","runtime":"local","pool":"shared","tier":2,"efforts":["high"]},
    {"model":"strong","vendor":"one","runtime":"local","pool":"shared","tier":2,"efforts":["high"]},
    {"model":"audit","vendor":"three","runtime":"local","pool":"shared","tier":3,"efforts":["high"]}
  ],
  "baseline":{"model":"engineer","effort":"low"},
  "reviewer":"review","researcher":"engineer","dispatcher":"engineer","stronger":"strong",
  "rubric":"Check acceptance tests and deliverables.",
  "limits":{"shared":1000000},"max_tokens":1000
}
```

During an upgrade, a dispatch interrupted under the previous version may conflict when retried because its optimizer seal and dispatch intent cover different routing content. Create a new plan instead of retrying that in-flight launch. / 升級期間，舊版本中斷的派工重試時可能因最佳化封存與派工意圖涵蓋的路由內容不同而發生衝突；請建立新計畫，不要重試該進行中的啟動。

## Compare past outcomes / 比較過往成果

`wefton optimize report --project <id> --by model --since 2026-12-01` compares finished work from stored evidence. Omit the project to use the selected project or, when there is none, all registered projects. The date is inclusive at midnight UTC and filters by the first production pass or the terminal task's update time. The default grouping is `model`. You can also group by `effort`, `vendor`, `role`, or `pack` (the ordered skill IDs recorded on the task). Use `--json` for structured rows, intervals, and advice.

`wefton optimize report --project <id> --by model --since 2026-12-01` 依據已儲存的資料比較已結束任務。省略專案時使用目前選取的專案，若未選取則查詢所有已登錄專案。日期從 UTC 當日午夜（含）起算，依首次正式審查通過時間或任務結束後的更新時間篩選。預設按模型分組，也可按推理強度（`effort`）、供應商（`vendor`）、角色（`role`）或任務記錄的有序技能組合（`pack`）分組。加上 `--json` 可取得結構化列、信賴區間與建議。

A task counts once when it has a production pass or ends in a terminal state. The first production review identifies the author and supplies the effort and vendor. The model comes from that author's earliest reported model on a linked turn through that review, with the review's recorded model as a fallback. Rounds and time are averages over tasks with a production pass. Cost uses weighted tokens from every recorded turn linked to the task, including failed work, divided by the number of accepted results. The weights for input, cache write, cache read, and output are 1, 1.25, 0.1, and 5. Missing counters and shared turns without per-task accounting make the cost unknown. JSON uses `null` when a value is unknown.

每件任務在正式審查通過或進入終止狀態後計入一次。首次正式審查提供作者、推理強度與供應商。模型依該作者截至初審時最早一筆回合紀錄，若無則採用審查時記錄的模型。平均輪數與時間以正式通過的任務計算。每件通過成果的成本為所有連結回合的加權 token 總量（含失敗任務）除以通過件數。輸入、快取寫入、快取讀取和輸出的權重為 1、1.25、0.1、5。缺少計數或共用回合無法分攤時，成本顯示未知。JSON 以 `null` 表示未知值。

A recommendation requires at least eight finished tasks per choice and known costs in the same tier and unit type. Using the optimizer's 90% Wilson interval for first-review passes out of finished tasks, the better choice's lower bound must exceed every other choice's upper bound. Its observed cost per accepted result must also be equal or lower. The report works with optimization off and issues advice only. A suggested seat command takes a seat name and, if needed, a human actor. For a skills pack, the suggestion is a leader's `DISPATCH` line for the next task.

每種選擇須有至少八件已結束任務，且同一任務等級與類型的各組成本均須已知，才會產生建議。使用最佳化器的 90% Wilson 信賴區間估計已結束任務的初審通過率。較佳選擇的下限須高於其他選擇的上限，且每件通過成果的成本須相同或較低。關閉最佳化時仍可查詢，報告僅提供建議。建議的建立席位的指令須填入席位名稱與操作身分；技能組合則顯示供主控套用於下一件任務的 `DISPATCH` 指令。
