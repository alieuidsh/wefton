---
name: wefton-dispatch
description: Open seats and handle dispatcher DISPATCH, RETURN, and SEATS_NEEDED lines; use when staffing or routing tasks.
---

# Wefton Seat Opening & Dispatch Handling (Tier 2)

Use this skill when staffing a project, preparing briefs, or responding to dispatcher host lines and returned tickets.

Agents write English: reports, questions, review summaries, messages to each other, always.

## Seat Ownership (`agent.spawn`)

- **Opening seats is leader-only**: only the leader holds `agent.spawn`; other agent actors are refused with `agent_spawn_forbidden`.
- **Dispatcher boundary**: the dispatcher holds `task.assign` (never `agent.spawn`), sees only its own pack folder (no workspace; network per the project policy), checks fixed brief fields and its supplied pack, and assigns work only to existing live seats.
- **Brief entry files**: opaque names (0 to 10), never opened; finding files and dependencies is the worker's job.

## Responding to Dispatcher Host Lines

The dispatcher uses `wefton dispatch decide` once per brief check. When it cannot run a command, it emits one of the following decision lines (fenced or quoted lines stay inert). It is told the form without a task id; the host also reads the same line with `<task-id>:` after the keyword:

1. **`DISPATCH: seat <seat>; tier <T0|T1|T2|T3>; review <none|sampled|full>; reviewer <agent|any>[; skills <id>[,<id>...]][; context <continue|compact|new>]`**
   - Choose a fitting seat marked `CAN START` in the pack. A busy seat can take work. Name the tier from the work described. For the first dispatch, the host records the tier from your line. It rechecks startability, project and role, including a named reviewer's role, before recording the decision. It records `tier`, `reviewPlan`, and `dispatchedBy` without raising the tier. The pack's `signals` line lists word-list hints for the tier choice, each with the word that gave it.

2. **`RETURN: <reasons>`**
   - The brief failed pre-dispatch checks; host returns it to its creator (`returnedBy`, `returnReasons`, `returnedAt`), audits `task.returned`, and notifies the creator.
   - Leader action: fix what `returnReasons` names (acceptance, constraints, scope), then re-delegate to the dispatcher.

3. **`SEATS_NEEDED: <role> x<count>[, <role> x<count>][; tier <T0|T1|T2|T3>]`** (roles: `worker`, `engineer`, `reviewer`, `researcher`; counts 1–32, no duplicate role)
   - The host records the shortage, audits `task.seats_needed`, and sends the creator proposed spawn commands or hold reasons.
   - The leader opens the seats. The dispatcher assigns the waiting task.

## Escalations

- **3rd FAIL (`tierReturnedToLeader`)** returns the task to its creator and preserves prior dead ends. Review them before revising the brief.
- **Budget exhaustion (`dispatch_budget_exhausted`)** stops dispatch and leaves the assignment unchanged. Check the current assignee before changing scope or budget, splitting, or cancelling.

Prefer a free seat whose recent tasks and changed folders show it did the same kind of work, and say `compact` for that seat. Say `new` when what the seat knows will not help.
