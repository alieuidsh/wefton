# A job is stuck

After an interruption check the next automatic retry. Follow the recovery command only if the request stops. A second assignment can duplicate work. Release only held work.
- `wefton runner status --project demo` — Check progress and holds. Avoid repeated polling.
- `wefton agent list --project demo --actor agent:agent_lead` — Find a free seat that can start. Skip seats with a hold.
- `wefton session holds --project demo` — Inspect uncertain work. Never assume a timeout means nothing happened.
- `wefton session recover --project demo --dry-run` — Preview recovery. Avoid restarting a live request.
- `wefton agent resume worker-1 --project demo --actor agent:agent_lead` — Resume a paused seat after fixing the cause. Skip if retry is scheduled.
- `wefton session release --project demo --actor human:you --work task-7 --outcome settled --reason "Verified delivery"` — Person only, after verifying effects. Never guess the outcome.

More topics for `wefton guide` — [Stop, hand over, resume](resume.md), [The allowance is ending](budget.md), [Manage the project runner](runner.md).
