# A message went missing

Every command takes a recorded message ID.
- `wefton message show msg-001 --project demo --actor agent:agent_lead` — Read the full message. Only a human, the project leader, or a seat named by the message can read it.
- `wefton message retry msg-001 --actor agent:agent_lead` — Retry a failed delivery. Avoid if receipt is uncertain.
- `wefton message withdraw msg-001 --actor agent:agent_lead` — Withdraw pending mail. This cannot undo completed work.
- `wefton message settle msg-001 --outcome done --actor agent:agent_lead` — Resolve an uncertain send after verifying receipt. Never guess.
- `wefton message resend --id msg-001 --project demo --actor agent:agent_lead` — Request an answer again. Avoid repeating a live request.

More topics for `wefton guide` — [Wait without asking](wait.md).
