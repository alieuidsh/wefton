# A worker needs help

Codex and ACP programs that advertise steering can receive a message mid-turn. Other vendors read it next turn. Antigravity starts each turn without the previous conversation, so include the context. Replies exist only for finished turns.
- `wefton task show task-7 --project demo --actor agent:agent_lead` — Read the brief and blockers. Skip for unrelated tasks.
- `wefton task ask "Which export format should I use?"` — Inside the worker turn, ask one blocking question. Skip for routine choices.
- `wefton message send worker-1 "Use CSV" --task task-7 --project demo --actor agent:agent_lead` — Answer by seat name. Avoid starting another assignment.
- `wefton task reply turn-7 --project demo` — Read the saved reply. Skip while the turn is still running.
- `wefton task precheck task-7` — Worker checks the change before delivery. Skip for a question.
- End the turn with `TASK_REPORT task-7: COMPLETE <one sentence>` — Worker reports completed work. Avoid claiming checks you did not run.

If the task is too big, the worker stops and asks once, naming the parts in plain words. Answer “continue in one piece” or “do only part one” to resume the same worker. To give the parts to separate workers, create a task for each part and cancel the original.

More topics for `wefton guide` — [A message went missing](messages.md), [Give one seat a task](assign.md), [A required check failed](checks.md).
