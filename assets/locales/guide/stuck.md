# 工作停滯

中斷後先查下次自動重試。請求已停止時才依提示復原。重複派工可能讓同一件事做兩次。
- `wefton runner status --project demo` — 查進度與暫停原因。避免反覆輪詢。
- `wefton agent list --project demo --actor agent:agent_lead` — 找可立即開始的空閒席位。略過暫停的席位。
- `wefton session holds --project demo` — 查結果不明的工作。逾時仍可能已執行。
- `wefton session recover --project demo --dry-run` — 預覽復原。勿重啟仍在進行的請求。
- `wefton agent resume worker-1 --project demo --actor agent:agent_lead` — 排除原因後恢復席位。已排定重試時略過。
- `wefton session release --project demo --actor human:you --work task-7 --outcome settled --reason "Verified delivery"` — 僅限使用者確認結果後執行。勿猜測結果。

其他 `wefton guide` 主題 — [停止、移交、繼續](resume.md), [額度即將用完](budget.md), [管理專案執行器](runner.md).
