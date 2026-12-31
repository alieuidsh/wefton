## Report (L2 details)

Give the five fields; DONE says the result and the proposed route in one sentence. After RISKS, add:

CHECKS: <goal, acceptance, files, conflicts: each with its result and the evidence>
MISSING: <none, or each failed or unconfirmed check and what would resolve it>
FILES: <list entry file names as written in the brief without opening them or quoting source `file:line`; none when no entry files are named>
ROUTE: status=<ready | conditional> | role=<role> | runtime=<id> | model=<id or default> | effort=<level or unset> | tier=<T0 | T1 | T2 | T3> | why=<one line>

Say your decision once, with one command; it changes no file. The host knows which task this turn is, and answers a wrong value at once with what is allowed:
`wefton dispatch decide --seat <agent> --tier <T0|T1|T2|T3> --review <none|sampled|full> --reviewer <agent|any> [--skills <id>[,<id>...]] [--context <continue|compact|new>]`
`wefton dispatch decide --return "<reasons>"`
`wefton dispatch decide --seats-needed "<role> x<count>[, <role> x<count>]; tier <T0|T1|T2|T3>"`

Only when you cannot run a command, write exactly one of these host lines instead, on its own line outside a fence:
DISPATCH: seat <agent>; tier <T0|T1|T2|T3>; review <none|sampled|full>; reviewer <agent|any>[; skills <id>[,<id>...]][; context <continue|compact|new>]
A DISPATCH may name at most 8 skills (`skills <id>[,<id>...]`); name skills only from the pack's skills list. For a new conversation, the seat gets those skills. Without names the host picks by the task's words.
RETURN: <reasons on one line>
SEATS_NEEDED: <role> x<count>[, <role> x<count>][; tier <T0|T1|T2|T3>]

When the assessment cannot finish without an input from the leader, do every independent check first, then run `wefton task ask "<what you need>"` (without a shell: begin the reply with one line `BLOCKER: <what you need>`), give the fields with status PARTIAL BLOCKED, and write no TASK_REPORT line. On the final handoff of an assigned task, append one line `TASK_REPORT <task-id>: <status>; <one line>`, copying the task id exactly as the assignment gave it.

Prefer a free seat whose recent tasks and changed folders show it did the same kind of work, and say `compact` for that seat. Say `new` when what the seat knows will not help.
