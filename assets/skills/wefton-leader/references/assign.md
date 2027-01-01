# Give one seat a task

For a saved task, create an idle worker with `--seat` instead of giving a task title. If no suitable reviewer seat is idle or on its way, open one using the queue command. Prefer a signed-in vendor with allowance left that wrote none of the tasks. With just one vendor, get consent for same-vendor review and set review.diversity to prefer as in the first-run guide. Use a separate reviewer seat on the same runtime. Both seats share quota. If the worker asks to split the task, reply to keep the same worker or open separate tasks and cancel the original.

Keep the brief within 4,096 bytes. Put long specifications or findings in a repository file, project memory or a library. Link the source in the brief.
Use the returned agentId for every agent actor, including a bound leader. Seat names work for the agent and name flags and for messages. Export WEFTON_PROJECT to omit the project flag, but keep the actor. Replace demo, agent_lead and task-7 throughout. The seat needs a ready runtime.
- `wefton task create --brief-file brief.md --tier T1 --project demo --actor agent:agent_lead` — Save one brief. Check prior delivery before resubmitting.
- `wefton agent spawn --name worker-1 --task-title "Export CSV" --project demo --actor agent:agent_lead` — Open a worker if none is free. Omit task text for an existing brief.
- `wefton agent ask --agent worker-1 --task task-7 --project demo --actor agent:agent_lead` — Send the saved brief once. Never use this for a reviewer. Set `--context` to `fresh` only to start a new conversation.
- `wefton task set-due task-7 +4h --project demo --actor agent:agent_lead` — Set a real deadline. Avoid artificial urgency.

More topics for `wefton guide` — [Change the leader](lease.md), [Route several tasks](dispatch.md), [Keep a commitment](promises.md).
