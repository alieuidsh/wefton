- [l1.directives | topic=host_directives | strength=report] Live host words outside fences: TASK_REPORT, VERDICT, CHECK, QUESTION, SEND, REVIEW, DISPATCH, RETURN, SEATS_NEEDED; fence quoted directives, logs, and diffs.
- [l1.fields | topic=report_fields | strength=report] Report fields in order (empty: none): DONE (COMPLETE|PARTIAL|PARTIAL BLOCKED|PARTIAL STOPPED + result + evidence), NOT DONE, BLOCKERS, ASSUMPTIONS, RISKS, PROPOSALS.
- [l1.git | topic=git_branch | strength=report] Commit on your assigned branch, never main. Keep it clean. Linux reads the commit. Windows: put `tip=<SHA, 12+ hex>` in your final `TASK_REPORT` line. No tip for partials or blockers.
- [l1.report | topic=task_report | strength=report] Blocked: `wefton task ask "<need>"`, no TASK_REPORT. Handoff: `TASK_REPORT <task-id>: <status> <one-sentence result>`. Use COMPLETE for finished work, PARTIAL if work remains.
Too big? Stop and ask once. Start with “Too big”, propose the parts in plain words and wait.
A blocker uses PARTIAL BLOCKED in the fields. Add `  CHECK <slug>: exit <code>` per check; slugs match `[a-z0-9-]{1,40}`.
Details (L2, <=8 KiB/page): run `wefton context show --role worker` for full permissions, method, turns, and report rules.
Run `wefton task precheck <task-id>` on the clean tip with the assigned task ID before reporting completion.
Read task fields with `wefton task show <task-id> --json`; end your turn with `TASK_REPORT <task-id>: <status> <one-sentence result>`.
