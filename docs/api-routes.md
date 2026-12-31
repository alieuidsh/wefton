# API routes: agents on your own API keys

[繁體中文](api-routes.zh-TW.md)

An API route lets agents work with an API key instead of a subscription, or
beside one. The agents run in `pi`, a coding program that wefton fetches and
checks itself. Linux only (on Windows: inside WSL2).

If Pi reports `pi_no_models`, ask the operator to check the API route. Checking a standalone binary does not install Pi. Sessions also verify the entire installation against the receipt from setup (`pi_folder_no_receipt` if missing).

## Start

1. Have the person run `wefton setup --runtime pi` in a terminal and answer
   `y` to the one question ("pi is paid by use through your API key. Go on?
   [y/N]"). That Yes authorizes API keys billed by use, and setup finishes in
   that same run. With no route stored yet setup still succeeds and its last
   line names the key to store (`Next: wefton api-route set ...`); with a
   route stored it says ready. For `--answers-file`, set `allowApiKeyModels` to
   `"on"`. The default is No, including for free providers and local endpoints.
   An agent can never answer the question: it is told to ask the person to run
   that line. Storing a key (step 2) is not the Yes. The Yes covers every
   project that says nothing itself; a project a person switched off stays off.
   Take the Yes back with an answers file holding `allowApiKeyModels: "off"`
   (confirmed), or at a terminal with `wefton setup --runtime pi
   --actor human:<name>` answered `n`. `setup fetch --runtime pi` asks the
   same question and keeps the Yes the same way; `fetch --check` never asks.
2. Store a key. Only a person types it; it is read without being shown and goes
   to the keyring of the Linux user. Any program that runs as you can read it
   there, like your own files; an agent in wefton's sandbox cannot. Linux forgets
   it when the machine restarts:
   `wefton api-route set --provider openrouter --model <model> --actor human:<name>`
   A provider wefton does not know also needs `--base-url <https address>`.
   When setup has not run yet, the answer names the setup line to run next.
3. Try it: `wefton api-route check --provider openrouter --actor human:<name>`
   A check can send up to three billable requests. Two may repeat a 17 KB
   prompt to check cache reporting. They share one turn allowance and count
   toward the key’s daily token limit. See today's use and any cost the
   provider reported in `wefton api-route list`. A token limit cannot
   guarantee a maximum price.
4. Give work to an agent: `wefton agent spawn ... --runtime pi.pi --model openrouter`
   The model of a `pi` agent is the name of a route.

A person changes routes and their limits, and runs checks with
`--actor human:<name>`. The leader can use configured routes within their limits.

## Several providers in an order

```
wefton api-route route-add --route work --provider openrouter --model <id> --actor human:<name>
wefton api-route route-add --route work --provider groq --actor human:<name>
wefton api-route route-order --route work --provider groq --position 1 --actor human:<name>
```

An agent with `--model work` uses the first entry. A limit, a 429 or a server error can move the call to the next provider. An ordinary malformed request (400) or unsupported method (405) goes back to the caller. A stored key is also a
route by its own name, and `all-keys` (also typed `default`) is the route of
every stored key.

## Limits: a brake, not a ration

| | default | what happens at the limit |
|---|---|---|
| a day, per key | 20000000 tokens | the next entry takes over; with none left the work waits |
| a day, per named route | none | free models go on; otherwise the work waits |
| one turn | 3000000 tokens | the turn ends, the work waits for a higher limit |

- Counted are input that was not cached, cache writes and output. Cached input
  is shown but not counted. Models known to cost nothing (`:free` of
  OpenRouter) have no limit.
- At 80 percent of a day the leader gets one notice. It speaks of the limit set
  in wefton, not of your balance at the provider.
- Work that waits for the day goes on by itself at midnight on your computer's
  clock. Any waiting work goes on as soon as its limit is raised. Files and
  conversation stay.
- A changed limit counts from the next request on, also for a turn that runs.
- Raise or switch off with one command:
  `wefton api-route route-limits --route openrouter --day-tokens 40000000 --actor <you>`,
  `--turn-tokens off`.
- If a provider does not report cached input, every step counts in full and an
  ordinary turn comes near 3000000 tokens. `check` finds this out, and `list`
  says so.

## What was used

`wefton api-route list`, `wefton status --human` and `wefton doctor` show the
same numbers: today's tokens, how many of them are an estimate, cached input,
what each route waits for. `wefton usage report --group-by provider` shows them
per provider, `--group-by day` by the days of your computer's clock. Where a provider names the cost in its answer, the sum is shown as
reported by the provider; wefton has no price list and no limit in money.

A request that got no whole answer (timed out, cut off, unreadable, or wefton
itself ended) stays counted with everything that was set aside for it, its input
and the most output it could have had, marked as an estimate.

## The key

The key stays on the host. The agent's sandbox has no network at all: it
reaches a relay of wefton with a word that is good for this turn only, and the
relay adds the key for the address stored with it, and for no other. Redirects
are not followed. A proxy set with `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` is
used for every provider that is not on this machine; `check` names it. Work that needs the network belongs to another program.

`wefton api-route remove --provider <id> --actor <you>` removes a route and its key.
