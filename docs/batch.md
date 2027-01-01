# Run several commands in one call

[正體中文](batch.zh-TW.md)

Use `wefton batch -` on the host. Set the project and actor first or put their flags on each line. Put `--data-dir` on the batch if needed. Each command keeps its normal permissions.

```sh
printf '%s\n' \
  "task create --brief-file 'fix login.md' --request-id create-42" \
  'agent ask --agent worker1 --task @1.taskId --request-id ask-42' \
  'wait --timeout 30' | wefton batch - --request-id handoff-42
```

Each line can start with `wefton`. Quotes group words, blank lines and `#` comments are ignored. The shell can feed the list through a pipe. The lines themselves cannot contain pipes, redirections or shell variables. A whole argument like `@1.taskId` reads a top-level scalar from line 1's JSON reply. Count blank lines and comments. The list is checked before execution. A field that can only be checked at runtime stops the dependent command if missing. Input limits are 256 KiB, 100 commands, 64 arguments per command and 8 KiB per argument.

The same input works with `wefton batch --file ops.jsonl`. A JSON line can specify an expected exit code, for example `{"cmd":["version"],"expect":{"exit":0}}`. The first unexpected exit stops the list. Use `--best-effort` to continue independent work. Text shows each outcome and the final answer. Use `--json` for every answer (up to 256 KiB each).

After interruption, send identical input with the same batch request ID, context and mode. Finished steps replay their status, IDs and referenced fields without repeating work. An unfinished task creation, spawn or ask with its own request ID can retry. Other uncertain effects are held for inspection. Use a fresh batch ID for new work.

If a command returned an unexpected exit code, replaying the same batch stops at that saved failure again in the default mode. Changing the input or mode requires a new batch `--request-id`. Check the effects of the failed command first. Submit only the work still needed. Replace references to completed lines with the values they returned, and renumber references within the new list.

## Linux workers and forms

Use references from the last browser look. You can also start with `open <url>` when you know the page. Only a final look is returned.

```sh
printf '%s\n' \
  "act e1 fill 'Mia Kent'" \
  'act e2 select West' \
  'act e3 click' | wefton browser batch -
```

A changed or missing control stops the batch and returns the current page. Check what was submitted before doing anything else. Browser actions have no automatic replay.
