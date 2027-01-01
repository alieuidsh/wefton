# Review: how much, and by whom

[繁體中文](review.zh-TW.md)

## How a piece of work goes

1. Your coding agent writes a brief.
2. A worker does the work in its own worktree and branch.
3. On Linux the host runs the brief's [acceptance commands](checks.md) on the reported commit. Both the worker and the reviewer see the written criteria. Check `wefton task show <task-id> --project <id> --actor <actor>` for changes to files named in commands and review any edits that could weaken the test.
4. When review is required, a reviewer reads the result in a fresh copy. Failed checks and review findings share the repair limit of 3 rounds by default (`review.max_rework_rounds`). At the limit the leader decides how to proceed.
5. Once acceptance passes and the project's check and review requirements are met, your agent can merge and close the task.

A reviewer’s FAIL stays FAIL in every round. From the second round, the reviewer should give PASS if only follow-ups remain. For a blocking finding, mark it `must` and describe the impact, how to reproduce it and the result. The runner may ask once for missing details.

Only the assigned reviewer should give a verdict. If none arrives, ask the reviewer again or reassign the review. A manual verdict entered from an unbound terminal carries `entrySource: host`. The reviewer name comes from the command. It cannot identify the person who typed it.

A worker can deliver an answer without a new commit when no files need changing: it gives the answer, writes `Nothing to commit` on a line of its own, and ends with the task’s COMPLETE report line. Questions or unfinished work are not answer-only completions.

To end a task without merging its work: `wefton task close <task-id> --drop --reason <text> --project <id> --actor <actor>`. The drop ends the task's running turns (worker and reviewer turns alike, their own processes only); queued or held turns never start. Half work stays in its seat folder, which the answer names together with what was stopped. Work already promoted to main is refused, never cancelled: the refusal names the batch and the `task close` command that closes it as done. A review copy (each part of a divided review too) in which anything changed is kept and named with its path; an untouched one goes with the drop.

By default a reviewer can fix a small defect in up to three existing text files, with at most 60 added or deleted lines. The task's mod can set these limits with `review.repair_files` and `review.repair_lines`. Lines in recognized test files are exempt from the line budget. The host publishes the repair, reruns the required checks and fast-forwards the original worker's worktree. When the mod requires confirmation (the default), it asks the worker in the same conversation; `CONFIRM` clears the task for the ordinary PASS path. When `review.confirm_repair` is false, a repair that passes the required checks proceeds without that question. A correction needs a new commit and a report with the reason. The original reviewer checks the difference from the published repair, even on a sampled task. When that reviewer is unavailable, the usual reviewer selection rules apply and the leader hears who takes over. A second reviewer repair goes directly to the project leader.

The worker has ten minutes from the first checkout attempt. If the worker is unavailable or the checkout cannot safely fast-forward, the host preserves local work and tells the project leader why. If the worker stays silent, the next runner sweep after the deadline transfers the decision to the leader. A late answer cannot release the repair.

The leader can confirm or use `wefton task return <task-id> --project <id> --actor <actor> --reason "your reason"` to send the task to the dispatcher for rework. Use `--to <seat>` to name a worker. Rework starts at the repaired commit by default. Use `--base before-repair` to start at its parent.

The leader can confirm a repair that has been handed over with `wefton review record --task <task-id> --project <id> --actor <actor> --reviewer <reviewer> --verdict PASS --summary CONFIRM`.

Split and integration reviews are tied to their assigned commit. If passing the review would require a repair, restore the review copy and record `FAIL` with findings.

## How much is reviewed

Each task has a tier from T0 (least) to T3 (most). New tasks default to T2. Existing tasks keep their recorded tier. `review.mode` decides which tiers are reviewed:

| `review.mode` | Reviewed |
|---|---|
| `standard` (default) | T0: automatic checks only. T1: 1 report in 5, and every report after a repair. T2 and T3: always. |
| `t3-only` | T3 plus the file exceptions below |
| `off` | nothing |

Changes to [recognized instruction files and other listed paths](project-files.md) get full review even below T3 in `standard` and `t3-only` modes. In `off` mode the leader gets a notice. Acceptance commands run in every mode. Work that was closed without a review because of the mode is marked as not reviewed in the audit record (`auto_review.unreviewed`) and in the note to your agent.

- For one project: `wefton settings set review.mode t3-only --project <id> --actor <actor>`
- For every new project: `wefton setup --review t3-only`

## Who reviews

Once the writers have seats, open a reviewer seat only if no suitable reviewer seat is idle or on its way. Follow the command in the queue for a signed-in vendor that has allowance and wrote none of this work. Eligible reviews start automatically. For manual assignment to a free seat, use `wefton review assign --task <task-id> --project <id> --actor <actor>` and follow the printed wait command. Read the review for any conditions left unchecked.

One decision picks the reviewer everywhere (`crates/review-rules/src/review_choice.rs:review_choice`): a free reviewer seat of another vendor is taken first, except when diversity is `off`. Only your or the leading agent's explicit reviewer goes before it, and only with `--override-diversity`; without that flag the named seat is only preferred among free seats of another vendor and may be replaced, with a notice.

- Only one vendor is set up, or another vendor has no reviewer seat: the notice names what to do. Depending on the answer and available seats, review waits or uses the same vendor.
- `review.diversity=prefer`: another vendor first, the same one when there is no other. Each same-vendor review is announced and recorded.
- `review.diversity=require`: the review waits until another vendor is there.
- `review.diversity=off`: the vendor does not matter; any free seat reviews.
- Unanswered (nothing stored, or `auto`): without an eligible other-vendor seat, review waits for the answer or a seat.
- To allow the same vendor for one task: `wefton review assign <task-id> --project <id> --actor <actor> --override-diversity`. Only you or the leading agent can do that, and the record says so.

The vendor is judged by program and model. A program that serves models of many vendors (Copilot, agy, pi, API routes) counts by its model. An agent whose vendor is not known never counts as another vendor; give it a model with `wefton agent set-model <agent> --model <model> --project <id> --actor <actor>`.
