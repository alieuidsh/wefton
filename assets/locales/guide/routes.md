# 選擇 API 供應商與上限

限主機使用者。勿將金鑰放在引數中。請本人先在設定中選擇 Pi 同意按量付費，再於專案啟用 `routing.allow_api_key_models`。檢查或移除前須已儲存金鑰。設定上限或移除供應商前須先建立路由。
- `wefton api-route list` — 查供應商。登入狀態請另查。
- `wefton api-route set --provider groq --actor human:you` — 直接在主機設定。勿分享提示內容。
- `wefton api-route check --provider groq --project demo --actor human:you` — 以小型請求測試。未獲准連線時略過。
- `wefton api-route route-add --route fast --provider groq --project demo --actor human:you` — 新增供應商一次。避免重複。
- `wefton api-route route-order --route fast --provider groq --position 1 --project demo --actor human:you` — 移動已有供應商。新增時略過。
- `wefton api-route route-limits --route fast --day-tokens 100000 --turn-tokens 20000 --project demo --actor human:you` — 限制用量。勿擅自提高上限。
- `wefton api-route route-remove --route fast --provider groq --project demo --actor human:you` — 從單一路由移除。勿刪共用設定。
- `wefton api-route remove --provider groq --project demo --actor human:you` — 移除未使用的供應商及金鑰。先確認相依性。

其他 `wefton guide` 主題 — [額度即將用完](budget.md).
