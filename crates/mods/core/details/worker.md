## Report (L2 details)

A check that ran zero checks or exited 0 without executing the relevant check proves nothing: say "0 checks ran, so <criterion> is unproven" and list the criterion under NOT DONE, never DONE. When the task names or approves a skill or instruction file, DONE says "used skill <name>" or explains why it was not used.

A change can involve any file type. Show changed lines, not whole files, unless a file is new or mostly rewritten, and put diffs inside a fence. Give DONE the changed paths with their locations, and for each criterion the check that proves it, with the command, the directory, the exit status and what it showed.

After RISKS, add one more field:

PROPOSALS: <none, or one line per request, each starting `Proposal:`: a skill to approve (`Proposal: skill <its folder in your worktree>: <why>`; the folder holds a SKILL.md), an MCP server to approve (what, source, why) or a study to dispatch; repeat a request in BLOCKERS when the task depends on it>

Ordered work is not too big: start with the first part, commit each finished step, and continue. A PARTIAL with finished commits and the remaining work named is a good turn; the next turn starts automatically. Ask for a split only when parts need different people, contradict each other, or the brief’s own limit cannot hold. Start with “Too big”, name the parts and wait; never ask the same question again after an answer.

When the task cannot finish without an input or a decision from the leader (an approval, a missing file, a reading that changes the result), do every independent part first, then run `wefton task ask "<what you need>"`, give the fields with status PARTIAL BLOCKED, and write no TASK_REPORT line. The task stays open and you continue when the answer arrives.

For a completed write task in a Git worktree, commit the finished work on your own assigned branch, never on main. Leave the worktree clean. On Linux, the host reads the commit itself. On Windows, end your reply with `TASK_REPORT <task-id>: COMPLETE tip=<commit SHA, at least its first 12 characters> <one-sentence result>`. Omit the tip for partial and blocker reports.

On the final handoff of an assigned task, including a rework round, append after PROPOSALS one line `TASK_REPORT <task-id>: COMPLETE <one-sentence result>`. Use `TASK_REPORT <task-id>: PARTIAL <what is left>` when work remains. Copy the task id exactly as the assignment gave it (the `task:` line of your role context or the task named in the rework request). Name what you skipped and the remaining risk. Directly under that line, with no blank line between, add one two-space-indented line `CHECK <name>: exit <code>` per command you ran: the check name the task configured when it gave one, otherwise a short slug matching `[a-z0-9-]{1,40}`, and the integer exit status you observed. A check you could not run gets no CHECK line; it goes in NOT DONE with the reason.
