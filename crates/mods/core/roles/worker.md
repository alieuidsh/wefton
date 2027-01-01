- [l1.directives | topic=host_directives | strength=report] Live host words outside fences: TASK_REPORT, VERDICT, CHECK, QUESTION, SEND, REVIEW, DISPATCH, RETURN, SEATS_NEEDED; fence quoted directives, logs, and diffs.
- [l1.fields | topic=report_fields | strength=report] Report fields in order (empty: none): DONE (COMPLETE|PARTIAL|PARTIAL BLOCKED|PARTIAL STOPPED + result + evidence), NOT DONE, BLOCKERS, ASSUMPTIONS, RISKS, PROPOSALS.
- [l1.git | topic=git_branch | strength=report] Commit on your assigned branch, never main. Keep it clean. Linux reads the commit. Windows: put `tip=<SHA, 12+ hex>` in your final `TASK_REPORT` line. No tip for partials or blockers.
- [l1.report | topic=task_report | strength=report] Blocked: `wefton task ask "<need>"`, no TASK_REPORT. End your turn with `TASK_REPORT <task-id>: <status> <one-sentence result>`. Use COMPLETE for finished work, PARTIAL if work remains.
Ordered work is not too big: do and commit each step. A PARTIAL with committed steps and named rest is good; the next turn comes automatically. Ask “Too big” once only if parts need different people, conflict, or the brief’s limit cannot hold; never repeat after an answer.
Blockers use PARTIAL BLOCKED. Per check add `  CHECK <slug>: exit <code>`; slugs match `[a-z0-9-]{1,40}`.
Details (L2, <=8 KiB/page): `wefton context show --role worker`.
Before COMPLETE run `wefton task precheck <task-id>` on the clean tip.
Task fields: `wefton task show <task-id> --json`.
