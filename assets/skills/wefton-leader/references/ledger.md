# Trace a review decision

Choices, batches and stacks are recorded ones; replace the samples with recorded IDs.
- `wefton review ledger query --project demo --actor agent:agent_lead --batch batch-9 --limit 20` — Find recorded events. Skip for live progress.
- `wefton review ledger explain --task task-7 --choice choice-3 --project demo --actor agent:agent_lead` — Trace a recorded choice. Avoid guessing intent.
- `wefton review ledger export --task task-7 --project demo --actor agent:agent_lead --out run.bundle` — Package evidence. Avoid sharing private records.
- `wefton review ledger verify --bundle run.bundle --project demo --task task-7` — Check a bundle. This alone cannot approve a change.
- `wefton review record --task task-7 --project demo --actor agent:agent_lead --reviewer reviewer1 --verdict PASS --summary CONFIRM` — Use only for an authorized confirmation of a reviewer repair. Never fabricate a verdict.
- `wefton review integrate --project demo --actor human:you --json` — Check integration before landing. Pipe one JSON request on stdin, e.g. `{"v":1,"op":"status","batch":"batch-9"}`. Avoid for a plain answer.
- `wefton review bisect --project demo --base 0123456789abcdef0123456789abcdef01234567 --members 1123456789abcdef0123456789abcdef01234567,2123456789abcdef0123456789abcdef01234567 --integration-ref refs/integration/batch-9 --actor human:you` — Isolate a batch failure with real commit IDs. Skip for a single change.

More topics for `wefton guide` — [Review and send back](review.md).
