# 協助工作者

Codex 和宣告支援即時引導的 ACP 程式可在回合中接收訊息。其他供應商要到下回合才讀取。Antigravity 不保留跨回合對話，請附上背景。
- `wefton task show task-7 --project demo --actor agent:agent_lead` — 查工作說明與卡住的原因。無關任務請略過。
- `wefton task ask "Which export format should I use?"` — 工作者在回合內提出一個阻礙進度的問題。例行選擇無須詢問。
- `wefton message send worker-1 "Use CSV" --task task-7 --project demo --actor agent:agent_lead` — 按席位名稱回覆。避免再次派工。
- `wefton task reply turn-7 --project demo` — 讀已儲存的回覆。回合尚未結束時略過。
- `wefton task precheck task-7` — 工作者交件前檢查修改。純問答略過。
- 以 `TASK_REPORT task-7: COMPLETE <一句話>` 作結 — 工作者回報完成項目。勿聲稱執行過未做的檢查。

任務太大時，工作者會停下來，用白話列出各部分並提問一次。回答「整件繼續」或「只做第一部分」，原工作者就會繼續。若要分派給不同工作者，請分別建立任務後取消原任務。

其他 `wefton guide` 主題 — [訊息遺失](messages.md), [指派任務](assign.md), [必要檢查失敗](checks.md).
