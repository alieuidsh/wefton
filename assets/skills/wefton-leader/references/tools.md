# Approve or retire a tool server

Decide and revoke by the recorded proposal ID.
- `wefton mcp --profile leader` — Serve a leader client on standard input. Skip for ordinary CLI calls.
- `wefton mcp-server list --project demo` — Check existing servers. Avoid duplicate proposals.
- `wefton mcp-server propose --project demo --actor agent:agent_lead --name notes --purpose "Read notes" --transport stdio --command notes-server` — Propose the least access needed. Never self-approve.
- `wefton mcp-server decide proposal-1 --principal human:owner --deny --rationale "Scope too broad"` — Person decides on the recorded ID. Avoid approving unknown tools.
- `wefton mcp-server replay --project demo --actor human:owner` — Finish interrupted decisions. Avoid creating another proposal.
- `wefton mcp-server revoke proposal-1 --principal human:owner` — Withdraw an approval. Check current users first.

More topics for `wefton guide` — [Reuse instructions or change a role](skills.md).
