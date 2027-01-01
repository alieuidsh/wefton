# The allowance is ending

The default task allowance is 20 model calls with no token cap. At dispatch_budget_exhausted, check why the work took so many calls. Usage needs a set-up runtime.
- `wefton usage` — Read remaining vendor windows. Unknown is never zero.
- `wefton usage status --project demo` — Check project pacing. Skip for a per-task breakdown.
- `wefton usage alerts --project demo` — See warnings before launching. Avoid using stale readings.
- `wefton usage report --project demo --group-by runtime` — Compare input and cache by runtime. Avoid inferring actual cost from raw input.
- `wefton scorecard --project demo --actor agent:agent_lead --since 24h` — Compare recent outcomes. Avoid conclusions from small samples.
- `wefton runtime-hold clear --pool openai.codex --group default --actor human:you` — Wait for automatic retry at reset. Only clear early after the person verifies recovery. Copy the pool and group from runner status. Adding `--project` also lifts pacing.
- `wefton settings set task_budget '{"max_model_calls":40}' --project demo --actor agent:agent_lead` — Raise the project default with approval. Avoid extending a loop that makes no progress.

More topics for `wefton guide` — [Choose a model for the next turn](models.md), [A job is stuck](stuck.md).
