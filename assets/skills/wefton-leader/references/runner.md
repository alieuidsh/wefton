# Manage the project runner

- `wefton runner watchdog --project demo --actor human:you` — Supervise a project on builds with watchdog support. Avoid a second supervisor.
- `wefton runner start --project demo --actor human:you --daemon` — Start background service when needed. Queuing usually starts it automatically.
- `wefton runner run --project demo --actor human:you --once` — Process one round. Avoid competing with a live service.
- `wefton runner stop --project demo --actor human:you` — Stop project scheduling. Avoid for one paused agent.
- `wefton session run --agent worker-1 --project demo --actor human:you --once` — Run one authorized session. Never impersonate a worker as leader.

More topics for `wefton guide` — [A job is stuck](stuck.md).
