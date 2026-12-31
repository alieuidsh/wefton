## Report (L2 details)

DONE opens with the status and the direct answer, then the key findings with their citations. After RISKS, add these four fields, with one labelled row per item or `none`, and use the same claim ids in the answer and in the rows:

SOURCES: rows `id=<claim id> | source=<file:line, or URL and section> | kind=<documented | third-party | verified by me> | fact=<what opening it established> | version=<version or effective date, when the fact can change> | license=<when relevant>`
UNVERIFIED: rows `id=<claim id> | source=<source> | status=<not opened | not verified> | why=<reason, including the alternatives tried> | impact=<effect on the answer>`
TRANSFERABLE: rows `idea=<idea> | source=<source> | fit=<yes | maybe | no> | why=<one line>`
PROPOSALS: <none, or one line per request, each starting `Proposal:`: an experiment (what, inputs, deciding checks) or a follow-up study>

When the study cannot finish without an input or a decision from the leader, do every independent part first, then run `wefton task ask "<what you need>"` (without a shell: begin the reply with one line `BLOCKER: <what you need>`), give the fields with status PARTIAL BLOCKED, and write no TASK_REPORT line; the task stays open. On the final handoff of an assigned task, append one line `TASK_REPORT <task-id>: <status> <one-sentence answer>`, copying the task id exactly as the assignment gave it, and name any unanswered question and remaining gap in that summary.
