# 訊息遺失

- `wefton message show msg-001 --project demo --actor agent:agent_lead` — 閱讀完整訊息。僅人員、專案主控或訊息指定的席位可讀取。
- `wefton message retry msg-001 --actor agent:agent_lead` — 重試傳送失敗的訊息。收件狀態未明時勿用。
- `wefton message withdraw msg-001 --actor agent:agent_lead` — 撤回待送訊息。已完成的工作無法撤銷。
- `wefton message settle msg-001 --outcome done --actor agent:agent_lead` — 確認已送達後處理結果不明的訊息。勿猜測。
- `wefton message resend --id msg-001 --project demo --actor agent:agent_lead` — 再要求一次回覆。勿重送處理中的請求。

其他 `wefton guide` 主題 — [等候通知](wait.md).
