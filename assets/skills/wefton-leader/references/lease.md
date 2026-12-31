# Change the leader

The default lease lasts 15 minutes. Your commands and waits refresh it only on their own project. After expiry acquire again. A seat name works for `--agent`. Always use the returned agentId for `--actor`.

- `wefton leader status --project demo` — Check the holder. Never assume a lease from a name.
- `wefton leader acquire --agent agent_lead --project demo --actor agent:agent_lead --ttl 900` — Take the lease when available. Avoid contesting a live leader.
- `wefton leader renew --agent agent_lead --project demo --actor agent:agent_lead --ttl 900` — Extend your current lease before expiry. Skip after transfer.
- `wefton leader transfer --to agent_next --project demo --actor agent:agent_lead` — Pass responsibility to the agreed successor. Avoid an unready seat.
- `wefton leader release --project demo --actor agent:agent_lead` — Give up an unneeded lease. Avoid leaving active work unattended.

More topics for `wefton guide` — [Give one seat a task](assign.md).
