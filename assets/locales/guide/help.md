# 協助工作者

Codex 和宣告支援即時引導的 ACP 程式可在回合中接收訊息。其他供應商要到下回合才讀取。Antigravity 不保留跨回合對話，請附上背景。
- `wefton task show task-7 --project demo --actor agent:agent_lead` — 查工作說明與卡住的原因。無關任務請略過。
- `wefton task ask "Which export format should I use?"` — 工作者在回合內提出一個阻礙進度的問題。例行選擇無須詢問。
- `wefton message send worker-1 "Use CSV" --task task-7 --project demo --actor agent:agent_lead` — 按席位名稱回覆。避免再次派工。
- `wefton task reply turn-7 --project demo` — 讀已儲存的回覆。回合尚未結束時略過。
- `wefton task precheck task-7` — 工作者交件前檢查修改。純問答略過。
- 以 `TASK_REPORT task-7: COMPLETE <一句話>` 作結 — 工作者回報完成項目。勿聲稱執行過未做的檢查。

有先後順序的工作不算太大：從第一部分開始，每完成一步就提交並繼續。以 PARTIAL 回報已完成的提交並列出剩餘工作，是好的回合；下一回合會自動開始。只有各部分需要不同的人、互相矛盾，或無法遵守簡報本身的限制時，才要求拆分。以「任務太大」開頭，列出各部分並等待；得到答案後不要再問同一問題。收到提問時，回答讓原工作者繼續，或建立各部分的任務並取消原任務。

其他 `wefton guide` 主題 — [訊息遺失](messages.md), [指派任務](assign.md), [必要檢查失敗](checks.md).
