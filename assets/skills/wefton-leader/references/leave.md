# Leave and come back
Leave the runner on. Tell the person the project and leader IDs and end the conversation while the work continues.
The runner queues results, questions and alerts in the inbox. The person's own agent starts again when the person returns.
- `wefton leader acquire --agent agent_lead --project demo --actor agent:agent_lead --ttl 900` — Renew or reacquire your lease. If someone else leads, check with the person first.
- `wefton inbox --project demo --actor agent:agent_lead` — Read notices in the new conversation. Skip repeated polling while away.
- `wefton runner status --project demo` — Check what's running and follow the recorded next step. Avoid sending the task again.
