# Choose a model for the next turn

- `wefton models list` — Check admitted names. Avoid guessing a model ID.
- `wefton agent set-model worker-1 --model gpt-6.1-terra --effort medium --project demo --actor agent:agent_lead` — Pick an available model for a free seat. Avoid changing a busy one.
- `wefton optimize status --project demo` — Check the experiment first. Skip for a vendor limit.
- `wefton optimize report --project demo --by model` — Compare results after review. Skip when evidence is sparse.

More topics for `wefton guide` — [The allowance is ending](budget.md).
