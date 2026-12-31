# Reuse instructions or change a role

- `wefton skill list --project demo` — Check approved folders. Avoid trusting a changed copy.
- `wefton skill route --project demo --task "summarize weekly usage" --top 3` — Preview relevant skills. This grants no approval.
- `wefton skill add ./skills/pdf-tables --project demo --actor human:you` — Approve inspected files. Avoid unreviewed sources.
- `wefton skill remove pdf-tables --project demo --actor human:you` — Withdraw approval. This leaves source files in place.
- `wefton mod list --project demo` — Inspect the active roles. Skip for tool permissions.
- `wefton mod copy builtin ./mymod` — Start a new role set. Avoid overwriting changes.
- `wefton mod check ./mymod` — Validate before switching. Review meaning separately.
- `wefton mod use ./mymod --project demo --actor human:you` — Choose checked roles. Avoid changing policy mid-task.

More topics for `wefton guide` — [Approve or retire a tool server](tools.md).
