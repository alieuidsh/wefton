# 追查審查決定

- `wefton review ledger query --project demo --actor agent:agent_lead --batch batch-9 --limit 20` — 找歷史事件。即時進度請另查。
- `wefton review ledger explain --task task-7 --choice choice-3 --project demo --actor agent:agent_lead` — 追查選擇原因。避免猜測。
- `wefton review ledger export --task task-7 --project demo --actor agent:agent_lead --out run.bundle` — 封裝證據。勿分享私人紀錄。
- `wefton review ledger verify --bundle run.bundle --project demo --task task-7` — 驗證封裝。仍須另行審查變更。
- `wefton review record --task task-7 --project demo --actor agent:agent_lead --reviewer reviewer1 --verdict PASS --summary CONFIRM` — 僅在獲准確認審查者修補時使用。勿捏造判定。
- `wefton review integrate --project demo --actor human:you --json` — 合併前確認整合。以 stdin 傳入一個 JSON 請求，例如 `{"v":1,"op":"status","batch":"batch-9"}`。純回答略過。
- `wefton review bisect --project demo --base 0123456789abcdef0123456789abcdef01234567 --members 1123456789abcdef0123456789abcdef01234567,2123456789abcdef0123456789abcdef01234567 --integration-ref refs/integration/batch-9 --actor human:you` — 用實際的 commit ID 找出整批失敗的原因。單一變更略過。

其他 `wefton guide` 主題 — [審查與退回](review.md).
