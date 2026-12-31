# Route several tasks

Run plan first; show and launch take its plan ID.
- `wefton dispatch plan --project demo --actor agent:agent_lead --task task-7 --tier T2 --est-lines 400` — Plan a larger change. Skip for a simple single-seat job.
- `wefton dispatch show --plan p1` — Inspect the returned plan ID. Skip if no plan exists.
- `wefton dispatch launch --project demo --actor agent:agent_lead --plan p1 --role worker` — Launch an approved plan once. Avoid duplicate seats.
- `wefton dispatch decide --return "Missing acceptance test"` — Dispatcher turn only. Never decide from incomplete evidence.
- `wefton dispatch check --project demo --actor agent:agent_lead --tier T1 --elapsed-minutes 20` — Check elapsed limits. Avoid guessing progress.
- `wefton dispatch telemetry --project demo --actor agent:agent_lead --idle-minutes 10` — Inspect idle capacity. Avoid polling.
- `wefton dispatch record --project demo --actor agent:agent_lead --goal-id g1 --task-id t1 --attempt-id a1 --runtime codex --model gpt-6.1-terra --tier T1 --wall-seconds 120 --verdict PASS` — Record observed outcomes. Never invent a result.

More topics for `wefton guide` — [Give one seat a task](assign.md).
