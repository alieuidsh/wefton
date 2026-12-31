# Several commands at once

Send known steps in one tool call. For a handoff, run batch with `-` as the file and pipe leader acquire and agent ask on separate lines. Stop at the first failure. Use `@1.taskId` for a task created on line 1.

On the host, save these two lines as ops.jsonl. Each cmd is an argument array without the program name. Results give exit codes. Run separately when you need output.

    {"cmd":["version"]}
    {"cmd":["guide","code"]}

- `wefton batch --file ops.jsonl --request-id audit-7` — Reuse the ID and identical file after interruption. Check uncertain steps before retrying. Never nest batches.
- `wefton version` — Check the installed build. Skip if you need project health.
- `wefton status` — Check readiness before queueing work. Avoid polling.
- `wefton guide code` — Read just the search page. Skip if you already know the syntax.

More topics for `wefton guide` — [Give one seat a task](assign.md), [Route several tasks](dispatch.md).
