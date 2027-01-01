---
name: wefton
description: Install and verify wefton. Use when setting up a project, delegating work to other agents, or resuming leadership.
---

# Wefton skill

You install wefton and lead. The person chooses programs, authorizes paid use and signs in separately for each vendor through wefton.

Start with `wefton guide`. Resume with `wefton guide leave`. Use `wefton-leader` to lead, `wefton-dispatch` to open seats and `wefton-handover` for review and close.

Agents write English: reports, questions, review summaries, messages to each other, always.

Run every command with a bounded wait. Add `--json` where the command accepts it (`setup`, `status`).
Errors look like `{"ok":false,"code":"...","reason":"...","message":"...","messageZh":"..."}`.

Workers: add `--json` to task show and precheck when you want fields instead of text; end your turn with `TASK_REPORT <task-id>: <status> <summary>` — that line is the report.

## Several commands in one tool call

Pass one command per line to `wefton batch -` on stdin. With the project and actor set, submit a brief and hand it to an existing seat in one call.

```sh
printf '%s\n' \
  "task create --brief-file 'my brief.md'" \
  'agent ask --agent worker1 --task @1.taskId' | wefton batch -
```

Keep any required project and actor flags on each line. Use the physical line number and a scalar JSON field as one argument. Batch checks the list first and stops at a failure. Use `--json` for results. In a Linux worker use `wefton browser batch -` with lines like `act e1 fill Mia` and `act e2 click` from the last look.

## Before the first project: how much review

If review mode is unset, explain the choices in the person’s language and ask once. Until they choose, `standard` applies.

| `review.mode` | Reviewed | Quota and risk |
|---|---|---|
| `standard` | T0 checks only, T1 every 5th report and after each repair, T2 and T3 always | reviews and repairs use the plan |
| `t3-only` | T3 and recognized instruction paths | lower tiers usually have no second reader |
| `off` | nothing | no automatic second reader |

Recognized instruction files and dot paths get full review unless review is off. With review off the lead still gets a notice. After the writers, open a reviewer seat only if no suitable reviewer seat is idle or on its way. With one vendor, ask the person before allowing same-vendor review.

Advice: two or more vendors signed in, `standard`; one vendor, `t3-only` (a reviewer of the same vendor shares its blind spots and uses the same quota).

- For every new project of this user: `wefton setup --review <standard|t3-only|off>` together with the setup command you run
- For one project: `wefton settings set review.mode <value> --project <id> --actor <actor>`

## Commands that exist in this release

- See which coding tools are signed in (Linux): `wefton login status --json`
- Signing in is the user's own step: ask them to run `wefton login codex|muse|grok|copilot|agy` in their terminal. Do not run it yourself.

- Inspect the machine (Linux only): `wefton doctor --no-canary --data-dir <path>`
- Initialize wefton: `wefton setup --json --data-dir <path>`
- Initialize with defaults (Linux): `wefton setup --defaults --no-project --json --data-dir <path>`
- Admit a runtime: `wefton setup --runtime-list-file <signed-list> --runtime <runtime-id> --runtime-binary <path> --actor <actor> --json --data-dir <path>`
- Fetch a vendor CLI from the reviewed release list: `wefton setup fetch --runtime <id> --actor <actor> --data-dir <path>`; check without downloading: `wefton setup fetch --check --runtime <id> --data-dir <path>`
- Copy this skill to an approved target: `wefton setup --operation skills-copy --target <dir> --confirmed --data-dir <path> --json`
- List skill targets: `wefton setup --operation skills --data-dir <path>`
- Paste an API key (Linux only, stdin): `printf %s "$key" | wefton setup --operation api-paste --runtime <id> --data-dir <path>`
- Check API key presence (Linux only): `wefton setup --operation api-status --runtime <id> --data-dir <path>`
- API routes (Linux only) let `pi` agents work on the person's API keys. The person chooses pi in setup and manages the routes. They enter the key with `wefton api-route set --provider <id> --actor human:<name>`.
  - See keys, routes, today's use and what waits: `wefton api-route list --json --data-dir <dir>`
  - Several providers in an order: `wefton api-route route-add --route <name> --provider <id> [--model <id>] [--position <n>] --actor <actor>`; then `wefton agent spawn ... --runtime pi.pi --model <name>`
  - Raise or switch off a limit; waiting work then goes on by itself: `wefton api-route route-limits --route <name> --day-tokens <n|off> --turn-tokens <n|off> --actor <actor>`
  - pi has no network, only its models: give work that needs the network to another runtime.
- Open sign-in links in the person’s browser. Their terminal login stays separate.
- Read per-project limits: `wefton project limits show --project <id> --data-dir <path>`
- Change per-project limits: `wefton project limits set <key>=<value> --project <id> --actor <actor> --data-dir <path>`
- Read every setting and where it comes from: `wefton settings show --project <id> --json --data-dir <path>`
- To stop the Linux host service, use the `host-service stop` subcommand with `--project` and `--data-dir`. Allow up to 30 seconds for open work. Use any work IDs the stop reports to follow recovery after startup.
- Change one setting: `wefton settings set <key> <value> --project <id> --actor <actor> --data-dir <path>`
- List the models and effort levels of each tool: `wefton models list --json --data-dir <path>`
- Set an agent model: `wefton agent set-model <agent> --model <model> --effort <effort> --actor <actor> --project <id> --data-dir <path>`
- Proof it is done: `wefton status --json --data-dir <path>`

## How the CLIs stay up to date

On Linux, the resident runner checks the signed list and installs eligible updates to wefton's own copies. Disable background CLI updates for a project's runner with `wefton settings set runtimes.auto_update false --project <id> --actor human:<name>`. Use `wefton maintenance` to apply updates manually. `status` and `doctor` show the current version and why an update is waiting.

On Linux, the runner also checks for a newer wefton release at most daily and tells the leader without installing it. Ask the person to finish running work before `wefton update --actor human:<name>`. Set `runtimes.wefton_release_check` to `false` to turn the check off. Codex hold and high weekly usage notices name a community reset-announcement site; wefton does not contact it.

## Code index search (`wefton find` / `wefton index`)

- Use `wefton find <symbol|refs|callers|callees|impact|text|files|related|outline> <query>` before reading whole source files; prefer narrowed queries within the default 4000-byte budget (`--byte-budget`, `--cursor`).
- Treat `name`-rung results (`"rung":"name"`, `"confidence":"lead"`) as leads only — verify the file/line before editing or citing.
- Check index health with `wefton index status --repo <id>` and rebuild on the host with `wefton index build --repo <id> --repo-root <path>`.

## Document search

- Start with `wefton library find "release approval rules" --limit 2`. Choose three to six specific words, including terms in the documents' language. Mention the file type and page, slide or table if known. Check the passage and its location. If the search says there is no close match or the passage doesn't answer, search the files directly.
- The person's libraries can also be searched by meaning, across Chinese and English. Off until switched on: `wefton settings set search.meaning on --actor human:<name>`, then `wefton library index <id>`. The next index downloads about 360 MB (more with pictures or sound) and it runs on this machine. Offer it, with that cost, when word search misses; the person decides. `wefton doctor` shows its state.
- `score` compares results within one search. `similarity` measures how closely a result matches by meaning. A high score alone cannot tell you whether the passage answers your question.
