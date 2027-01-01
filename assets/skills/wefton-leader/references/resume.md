# Stop, hand over, resume

Choosing fresh context starts a new conversation even on the same task. The old worker tree moves aside intact, including staged and ignored files. Read the returned path and inspection command before using the new tree at the old path.

After the person suspends effects, running turns finish and new requests wait. Ask the person to follow the resume command in status. The runner picks up queued requests. Check the current request and any retry first. Replace sample IDs with the recorded ones.
- `wefton session stop --agent worker-1 --actor agent:agent_lead --project demo` — Stop one session. Avoid shutting down the project for one seat.
- `wefton task hand-over task-7 --agent worker-2 --project demo --actor agent:agent_lead` — Transfer the same task to a free seat. Never create a duplicate.
- `wefton agent resume worker-1 --project demo --actor agent:agent_lead` — Unpause the owner. Skip after handover.
- `wefton setup --operation suspend-effects` — Person only. Pause new requests. This cannot stop a running turn.
- `wefton status` — Ask the person to run the displayed resume command after suspension. Never resubmit queued work.
- `wefton runner resume` — After a reboot, restart runners that were meant to run. This skips projects stopped explicitly. For those, use the start command in runner status. Skip for one paused seat.
- `wefton agent retire worker-1 --keep-refs --project demo --actor agent:agent_lead` — Retire a finished seat. Avoid while it owns work.

More topics for `wefton guide` — [A job is stuck](stuck.md), [Change the leader](lease.md), [Manage the project runner](runner.md).
