# Review and send back

Use manual assignment only for a free reviewer seat. Record the summary, artifacts and checks before closing. Sandboxed workers file their report on the final line of the turn.

For one PASS, use the printed promotion. For two or more, copy the combined check from the inbox, including its JSON. Follow the plan and run commands. If the check fails, return the named task. Promote the rechecked batch so its writer starts on the new main. Wait for another PASS and promote the fix.

After assignment use the printed wait for the verdict. Assign and return only reported work. For ordinary rework give a reason and reserve `--to` for pending repairs. Verify and promote only commits. For a question answered without a commit, close with the answered flag. An answered close needs the saved reply and a clean tree. If closing with `--waive-review` leaves REPORTED, run the printed promotion and close afterward. A new revision needs its own review or waiver.
- End the turn with `TASK_REPORT task-7: COMPLETE <one sentence>` — Only the assignee's final line reports before closing. Report only verified work.
- `wefton review assign --task task-7 --project demo --actor agent:agent_lead` — Request manual review. Never send the reviewer a direct assignment.
- `wefton review verdict pass --reason "CSV round trip passed"` — Only the assigned reviewer after checking the change. Never decide for them.
- `wefton task return task-7 --project demo --actor agent:agent_lead --reason "Quote embedded commas"` — Send back a concrete defect. Skip for accepted work.
- `wefton review verify --task task-7 --project demo --actor agent:agent_lead` — Verify signed PASS. Skip before the verdict.
- `wefton review promote --task task-7 --project demo --actor agent:agent_lead --expect-main 0123456789abcdef0123456789abcdef01234567` — Use the freshly checked main ID. Stop if it moved.
- `wefton task close task-7 --answered --project demo --actor agent:agent_lead` — Close a delivered answer. Omit the answered flag after landing code.

More topics for `wefton guide` — [Trace a review decision](ledger.md), [A required check failed](checks.md).
