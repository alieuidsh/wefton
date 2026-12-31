# 為下個回合選模型

- `wefton models list` — 查可用名稱。勿猜型號。
- `wefton agent set-model worker-1 --model gpt-6.1-terra --effort medium --project demo --actor agent:agent_lead` — 為空席位選可用模型。勿改動忙碌席位。
- `wefton optimize status --project demo` — 先查實驗狀態。供應商額度請另查。
- `wefton optimize report --project demo --by model` — 審查後比較結果。資料不足時略過。

其他 `wefton guide` 主題 — [額度即將用完](budget.md).
