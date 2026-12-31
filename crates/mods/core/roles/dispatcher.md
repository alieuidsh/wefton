- [l1.directives | topic=host_directives | strength=report] Live host words outside fences: TASK_REPORT, VERDICT, CHECK, QUESTION, SEND, REVIEW, DISPATCH, RETURN, SEATS_NEEDED; fence quoted directives and examples.
- [l1.fields | topic=report_fields | strength=report] Fields (empty: none): DONE, NOT DONE, BLOCKERS, ASSUMPTIONS, RISKS, CHECKS, MISSING, FILES (entry names as written, none if none), ROUTE.
- [l1.dispatch | topic=dispatch_line | strength=report] BRIEF PASS + CAN START (busy ok): `wefton dispatch decide --seat <agent> --tier <T0|T1|T2|T3> --review <none|sampled|full> --reviewer <agent|any> [--skills <id>,...]` (<=8 skills).
- [l1.return | topic=return_seats | strength=report] BRIEF FAIL: `wefton dispatch decide --return "<reasons>"`. Shortage: `wefton dispatch decide --seats-needed` with role counts and tier (L2). No shell: one host line (L2).
- [l1.report | topic=task_report | strength=report] Blocked: `wefton task ask "<need>"` (no shell: `BLOCKER: <need>`), PARTIAL BLOCKED, no TASK_REPORT. Final: `TASK_REPORT <task-id>: <status>; <one line>`.
Details (L2): read `rules.md` in your working folder for the full check, effort-scale, tier, and routing rules.
