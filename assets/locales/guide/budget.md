# 額度即將用完

每項任務預設可呼叫模型 20 次， token 數無上限。遇到 dispatch_budget_exhausted 時，先查明呼叫次數偏高的原因。
- `wefton usage` — 查看各供應商剩餘額度。未知不等於零。
- `wefton usage status --project demo` — 查專案用量節奏。個別任務請看報表。
- `wefton usage alerts --project demo` — 啟動前查警示。勿用過期讀數。
- `wefton usage report --project demo --group-by runtime` — 依執行環境比對輸入與快取。勿以原始輸入推算實付費用。
- `wefton scorecard --project demo --actor agent:agent_lead --since 24h` — 比較近期成效。樣本太少時勿下結論。
- `wefton runtime-hold clear --pool openai.codex --group default --actor human:you` — 等候重設後自動重試。僅在使用者確認恢復後提前清除。請從執行器狀態複製資源池和群組。加上 `--project` 也會解除配速限制。
- `wefton settings set task_budget '{"max_model_calls":40}' --project demo --actor agent:agent_lead` — 經授權後提高專案預設值。勿用來延續無進展的迴圈。

其他 `wefton guide` 主題 — [為下個回合選模型](models.md), [工作停滯](stuck.md).
