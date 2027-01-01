# How the use of your plans counts

[繁體中文](usage.zh-TW.md)

`wefton usage status` shows what is known now, `wefton usage report` what was used.

## When a weekly allowance is used up

When a turn reports a recognized quota error, the affected runtime pool and quota group are held. `wefton usage status` shows known usage windows, used percentages and reset times; missing readings remain unknown. A quota error does not itself provide a used percentage.

`wefton runner status` shows quota holds, their pool and group, and the time until which each is held. A default group hold affects the pool; a model-scoped hold affects that group. Other available pools and groups can continue. When a known reset arrives, the hold expires and the runner can resume waiting work without a restart. If a reset cannot be determined, the program may use a short fallback hold and retry.

The status line includes `wefton runtime-hold clear --pool <id> --group <id> --actor human:<name>` for releasing a hold early. Check the shown pool and group before clearing it.

## Cached input

`wefton usage report --group-by runtime` and `--group-by project` show recorded input and cached input. Missing counts remain unknown; they are not treated as zero. The JSON report exposes `cache_read_tokens`.

These counts are per-turn usage, separate from the plan allowance readings below. The optimizer's weighted score uses the cache-read weight for the cached part of direct Codex input; an unreported cache-write count remains unknown in the token breakdown.

## How the use of a plan decides

- A reading of how much of a plan is used counts for one hour, also when a later try to read it failed. What the turns report comes first.
- A runtime whose CLI answers its own usage is asked again in a closed sandbox that holds its sign-in read only: Codex beside its turns; Grok, Antigravity and Copilot between theirs. Other CLIs are read from what their turns report.
- A failed read is tried again after 1, 2, 5, 10 and 15 minutes, then every 15 minutes; nothing waits for the reader meanwhile. `usage` and `doctor` show since when a vendor has been unreadable and why in words.
- When a plan reading fails and no daily cap is set, work goes on. The leader gets one notice per unreadable period and `wefton usage status` shows that work is uncapped. A CLI that reports an exhausted plan or rate limit can still hold the pool until the time it names.
- Grok's `payAsYouGo.mode` of `unlimited` only means no monthly cap was set: `usage` says so and never warns nor stops a turn because of it. Copilot overage is reported as allowed-or-not past its plan, never as money already spent.
- A count of turns per day applies only if you set one: `wefton project limits set usage.fallback_turns_per_day=<n> --project <id> --actor <actor>`. It says so at 80 %; at the limit the pool waits until local midnight or until the usage can be read.
- Pacing (holding work back to spread a plan over its window) is off until you switch it on: `wefton project limits set 'usage.pacing={"enabled":true}' --project <id> --actor <actor>`. Nobody is asked about it; past 70 % of an allowance the leader's notice names this setting once.

## What can be read about each program

| Program | What can be read | When | At the limit |
|---|---|---|---|
| Codex | used percent and reset (5 hours, week) | from its turns; an old reading is asked again beside them | the pool waits until the reset |
| Muse | used percent and reset (short, week) | from its turns | the pool waits until the reset |
| Grok | plan, period, used percent, reset, pay-as-you-go | between its turns | the pool waits until the reset |
| Antigravity | what remains and reset per group of models (5 hours, week) | between its turns | only turns with a model of that group wait |
| Copilot | premium requests used, reset and whether overage is allowed | between its turns | the pool waits until the reset |
| pi | nothing: the program does not tell | — | work goes on; its own refusal holds the pool |

A group of models holds only the turns whose model it names. A model that no group names, or more than one, is held by none, and `usage status` says so. Which pool a turn's model belongs to comes from the runtimes' data; a live reading's own model list wins. A part of an answer that cannot be read holds nothing; the status names the pool and the field. Turns differ too: only Codex (and ACP programs that announce steering) takes a message into the running turn — wefton gives the message to other vendors in their next turn; Antigravity keeps no conversation between turns; shortening a long conversation works for Codex and Muse only.

## Muse contributor mode

On Linux and WSL2, wefton starts Muse with `--contributor-mode off`. This opts that run out of sharing prompts and answers with Meta for training through its contributor program. The setting applies only to that program. Check each provider’s terms for other uses of your data.

## Pool holds and extra use

A provider's error channel can give a reset or a retry time. After a short answer with no tools, file changes or commits, Wefton checks fresh usage before deciding whether the pool actually refused the turn. With headroom or an unavailable reading, it keeps the answer as received.

An unexplained failure leaves the pool open. If a request is interrupted, only that request follows the retry schedule. A vendor rate refusal can delay the affected pool. A quota refusal or a reading at 100% holds each exhausted allowance separately. For example, when a shared account resets, other models can start while a model with its own exhausted limit still waits. Each hold ends at its own reset. Without a reset time, the provisional wait lasts up to five minutes. A fresh reading can release a hold early when every window for that allowance has at least 5% left and the configured reserve permits it.

Use `wefton runner status` to find the pool and group. To clear that hold, use `wefton runtime-hold clear --pool <runtime> --group <group> --actor human:<name>`. Clearing a hold does not retry a request. Adding `--project <id>` also lifts pacing for that pool in that project, even if no hold was cleared. The override lasts six hours by default. Set `--for` to change its duration.

At 100% of a plan, the affected pool waits for its reset. To allow extra use, a person can set `wefton project limits set usage.extra_spend_cents=<ceiling> --project <id> --actor human:<name>`. The default is zero. Wefton checks the latest vendor-reported `usedCents` before starting extra work and holds the pool when the counter reaches the ceiling or the reading is unavailable. The ceiling applies to the vendor's reported total and is checked at admission. An already started turn can increase the total.

Grok's `unlimited` setting means it reports no monthly cap for extra use. It applies only to credit you bought, and Grok's CLI does not report that balance. Copilot can report that it allows overage, but it does not report the cents needed for Wefton's extra-use limit.

## Cost of a task result

`wefton task show <task-id> --project <id> --actor <actor>`, `wefton usage` and `wefton usage report --group-by task` show recorded turns and their weighted token cost. The score adds input, 1.25 times cache writes, 0.1 times cache reads, and 5 times output. When a required component is missing or only an estimate is available, the score reads `not known`. Direct Codex input already includes cache writes, so a separate unreported write count is not needed for its score. A turn belongs to a task's score when its record names one task. Set `tokensave.cost_scoring=disabled` in project limits to hide these scores. A task may use 20 model calls by default, tokens uncapped; when the budget is spent, dispatch refuses with `dispatch_budget_exhausted`, and a person raises it with `wefton settings set task_budget '{"max_model_calls":40}' --project <id> --actor <actor>`.
