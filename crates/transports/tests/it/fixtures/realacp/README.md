# Recorded real-program answers

Two kinds of files. Read this before trusting one.

## Recorded without a login (raw bytes, 2026-12-24)

Run in bubblewrap (`--unshare-all`, empty home, no network, no login, no
prompt, no quota) against the downloaded real programs:

- `grok-initialize.json`: `grok agent --no-leader stdio` answer to
  `initialize` (grok 2.0.21). Three values replaced with fixed
  synthetic ones: `_meta.agentId`, `_meta.agentInstanceId`,
  `_meta.hostname`. Everything else is verbatim. Note: NO `agentInfo`
  key at all.
- `copilot-initialize.json`: `copilot --acp` answer to `initialize`
  (copilot 1.0.127), verbatim. `agentInfo.name` is `Copilot`.
- `grok-session-new-refused.json`: grok answer to `session/new`
  without a login, verbatim: -32000 with `data`.
- `copilot-session-new-refused.json`: copilot answer to `session/new`
  without a login, verbatim: -32000 without `data`.
- `grok-version.txt`, `copilot-version.txt`: `--version` outputs,
  verbatim.

Request ids are as recorded (initialize 1, session/new 2). Stand-ins
that serve these bytes substitute the request id of the live call.

## Reconstructed from the signed-in facts (no raw bytes exist)

`session/new` success needs a login, which these recordings never performed.
These two files are rebuilt from the measured facts of signed-in runs
 (model lists, option ids, current values, counts, modes).
Every account name, token and id is synthetic (`rec-session-*`).

- `grok-session-new.json`: 4 models (current grok-4.7), modes
  default/plan/ask, one `model` option, NO effort option (the real
  session carries none; wefton offers no effort levels for Grok, whose
  command line says its effort flag has no effect here).
- `copilot-session-new.json`: 18 models with `auto` twice (current
  claude-sonnet-5.5), 3 session-mode URIs, options `mode` (3),
  `model` (18), `reasoning_effort` (5, current medium), `allow_all`
  (current off).

- `grok-effort-settings.json`: how a level is set and refused: it is a
  setting of the model id, asked per model. No account data.

Unconfirmed without a login, and how the files deal with it:

- The JSON key spellings (`id` vs `optionId` for options; `values` vs
  `options` vs `enum` for value lists; the `modes` key shape) are NOT
  in the measured facts. The files use standard ACP `id` for options and rotate
  the three value-list spellings across options, so the suite proves
  the parser against every spelling it accepts. The legacy `optionId`
  spelling is covered by synthetic unit cases, not by these files.
- The 5 `reasoning_effort` level names follow the shipped profile
  (minimal/low/medium/high/xhigh); only the count (5) and the current
  level (medium) are confirmed. The CLI documents 7 levels
  (none/minimal/low/medium/high/xhigh/max).
- The `allow_all` value list (count 3) is omitted: only the current
  value `off` is confirmed.
