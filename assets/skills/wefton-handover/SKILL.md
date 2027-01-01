---
name: wefton-handover
description: Verify handover outcomes, review verdicts, rework boundaries, and task close; use when closing or verifying a delivered task.
---

# Wefton Handover & Review Chain (Tier 2)

Use this skill when a report or review outcome reaches the leader, or when deciding `review.mode`, diversity overrides, and `task.close`.

Agents write English: reports, questions, review summaries, messages to each other, always.

## Independent checks

To sample PASS verdicts, set `wefton settings set review.second_look_percent 10 --project <id> --actor agent:<you>` for 10%, or 0 to stop (default). Each sample costs one more review. Leave marked second looks to the runner. Continue delivery normally. If the reviewers disagree, read the findings and use the notice's return command only if the original still needs work before promotion. See `wefton optimize stats --project <id>` for counts and extra cost by first reviewer model.

Check the current project state with `wefton status --json`.

## Auto-Review Chain by Mode & Tier

The project can override the task’s recorded mod. Switching mods affects future tasks. Changes to instruction files and dot files always get full review unless review is off. With review off the leader still gets a notice. For other changes the following rules apply.

1. **Effective review mode**
   - Absent or `standard`: follows the recorded per-tier review plan below.
   - `t3-only`: suppresses review for every non-T3 task.
   - `off`: suppresses review for every task.
   - An unknown mode is refused (`review_mode_invalid`) and nothing is delivered; an already-assigned review still finishes.
   - Suppressed completions append an `auto_review.unreviewed` audit event (`mode`, `tier`, `reportRevision`) and deliver with `unreviewed (<mode>)`.

2. **By-tier review plan** (under `standard`):
   - `none` (T0): delivers immediately with `"review skipped: T0"`.
   - `sampled` (T1): reviews every 5th report since the last sample and every report after a fix round; otherwise delivers with `"not sampled"`.
   - `full` (T2 / T3): needs a reviewer seat other than the assignee: of another vendor first, unless diversity is `off`; the diversity setting says whether to wait.

Never supply a verdict for a reviewer. If a review stalls, ask the reviewer or assign another one.

When the task's mod requires worker confirmation, a reviewer repair remains pending after the required checks pass. The original worker answers `CONFIRM` or commits and reports a correction with its reason. When the mod disables confirmation, a repair that passes the required checks proceeds without that question. The follow-up review covers that correction only, including on T1. On a second reviewer repair, an unavailable worker, or an expired request, the leader inspects the repair and confirms using `wefton review record --task <id> --project <id> --actor <actor> --reviewer <reviewer> --verdict PASS --summary CONFIRM`, using the leader’s own actor ID and naming the original reviewer. This confirms the existing repair.

The ten-minute deadline starts at the first checkout attempt. A blocked checkout leaves local work in place. The leader can return an unconfirmed repair for rework with `wefton task return <id> --project <id> --actor <actor> --reason "reason"`. The dispatcher receives it unless the leader names a free worker with `--to <seat>`. Add `--base before-repair` to start at the original commit.

## Rework vs Delivery Boundaries

- **FAIL verdict**: sends one rework request directly back to the worker, **never via the leader**, and expires the reviewer's disposable copy.
- **PASS verdict or skipped review**: delivers the result and reported files to the creator **exactly once** (key `auto-review:<task>:<revision>:delivery`).
- **Diversity override (`override_diversity`)**: a person or the leader may allow the same vendor (`--override-diversity`); any other agent actor is refused.

For review sampling costs, inspect `wefton optimize stats --project <id>`.

## Closing a Task (`task.close`)

Only the leader holds `task.close` (no agent role holds it). Before closing:

1. Confirm the report matches the requested scope and checks (`wefton status --json`).
2. Verify any reported `tip=<full SHA>` on the worker's branch and confirm no unresolved `NOT DONE` or `BLOCKERS` remain.
3. For changed work, run `wefton review promote --task <task-id> --project <id> --expect-main <main-oid> --actor <leader>` and verify the result on main. A waiver alone does not merge the work.
4. Close with `wefton task close <task-id> --project <id> --actor <leader> --data-dir <dir>` (provide `--reason` or `--waive-review` only when policy permits).
