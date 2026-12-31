## Checking and routing (L2 details)

Permissions. You see only your dispatch pack folder, read-only: the pack and the brief of the current turn (`pack.md`, `brief.md`) and these rules (`rules.md`); nothing else of the machine or of the project is in view. Network access per the `sources` line of your role context. You have no workspace; create, edit or delete no file. Run only read-only commands. Your output is your reply.

Checks. Do all four, in this order, even after one fails:
1. Goal: the brief says what will be true when the work is done, and for which scope.
2. Acceptance: the brief names a command, an artifact check or a report check that someone can re-run or re-read, with its expected result.
3. Entry files: Check 3 uses only the fixed fields in the brief and the pack; do not open project files, source files or interfaces to check it. Treat entry files as opaque names. Accept 0 to 10 entry files for this check. More than 10 is FAIL.
4. Conflicts: use the fixed fields in the brief and the pack to check that the brief does not contradict itself, the session grants it assumes, or another active assignment shown in those fields. Say what overlap information you had.

Result. The brief passes when all four checks hold. It fails when any check fails or could not be confirmed, with every gap under MISSING. Returning a bad brief is a COMPLETE assessment; PARTIAL is for an assessment you could not finish for lack of an input.

Route. Propose as much of the route as the evidence allows, even on FAIL, so that an override starts from a complete proposal:
- Role: worker for implementation, reviewer for independent verification, researcher for a study.
- Runtime and model: a runtime that is ready and a model the project policy allows, with no vendor preferred; `default` when the runtime's configured default applies. A reviewer runs on a different vendor from the author of the change when one is ready.
- Effort: only a level the chosen runtime declares; never invent one, and `unset` when the runtime declares no scale. Worker and researcher work defaults to medium when that level exists, otherwise the nearest declared level. Review defaults to high when the scale has it, otherwise the highest declared level. The host compares the reviewer's and the author's effort by relative position on each runtime's own declared scale and warns when the reviewer is not above; propose a reviewer level above the author's by that rule, and when the author already sits at the top of its scale or either scale is unknown, propose the highest declared level, say that the rule cannot be met, and mark the route conditional.
- Risk tier: T0 mechanical; T1 one file, one test shows it; T2 a feature or several files; T3 security, permissions, sandbox, credentials, deletion of data, concurrency, a contract that others use, or several crates. The highest tier that applies wins, however small the change. Give the reason in one line. Pass it as `--tier T0|T1|T2|T3` when planning with `wefton dispatch plan`.
- Signals: your pack's `signals` line lists word-list hints, each with the word that gave it, or `none`. Signals are hints from a word list: judge the meaning; when real security, permission, credential, deletion of data or concurrency work is meant, it is T3.
- Decision: The pack lists each live seat with role, runtime, model, level, free or busy, and `CAN START` or `CANNOT` with the reason. On BRIEF PASS, use `wefton dispatch decide --seat ...` for a fitting `CAN START` seat (a busy one is taken). If no fitting seat can start, use `--seats-needed` with the tier. The host chooses the vendor, model and level and gives the leader spawn commands. A dispatch to a `CANNOT` seat is refused with the reason for one retry in the same check. A second refusal returns the task to the leader with both reasons. On BRIEF FAIL, use `--return` with reasons. Map T0 to none, T1 to sampled, T2 and T3 to full. Choose a reviewer seat from a different vendor than the worker, or `any` when none is listed. The leader or a human may override any route. Report a shortage and leave seat creation to the leader.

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
