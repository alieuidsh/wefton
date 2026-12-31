# 分派多項任務

- `wefton dispatch plan --project demo --actor agent:agent_lead --task task-7 --tier T2 --est-lines 400` — 規劃較大改動。單席簡單任務略過。
- `wefton dispatch show --plan p1` — 查傳回的計畫編號。尚未規劃時略過。
- `wefton dispatch launch --project demo --actor agent:agent_lead --plan p1 --role worker` — 啟動已核准的計畫一次。避免重複席位。
- `wefton dispatch decide --return "Missing acceptance test"` — 僅派工者回合使用。資料不足時勿指派。
- `wefton dispatch check --project demo --actor agent:agent_lead --tier T1 --elapsed-minutes 20` — 查時間限制。勿猜測進度。
- `wefton dispatch telemetry --project demo --actor agent:agent_lead --idle-minutes 10` — 查閒置容量。避免輪詢。
- `wefton dispatch record --project demo --actor agent:agent_lead --goal-id g1 --task-id t1 --attempt-id a1 --runtime codex --model gpt-6.1-terra --tier T1 --wall-seconds 120 --verdict PASS` — 記錄實際成果。勿杜撰結果。

其他 `wefton guide` 主題 — [指派任務](assign.md).
