# MCP tools / MCP 工具

On the host, the command printed by setup starts `wefton mcp` with the typed
V1 leader tools. Send these two lines on standard input, read one reply per
line on standard output, then close the input. The first reply lists tools.
The second prints an example task brief.

在主機上，setup 印出的 `wefton mcp` 指令預設提供主控的 V1 具型別工具。
從標準輸入送出以下兩行，從標準輸出逐行讀取回覆後關閉輸入。
第一筆列出工具，第二筆印出工作說明範例。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task","arguments":{"args":["create","--example"]}}}
```

The leader gets `wefton_search`, `wefton_relations`, `wefton_outline`,
`wefton_status` and nine [command groups](command.md) — `status`, `agent`,
`task`, `wait`, `message`, `result`, `review`, `project` and `usage`.
Use the CLI for other guide steps such as `leader acquire`. Launched agents
get role-specific tools. Host tests can request the old command list with
`wefton mcp --mcp-surface legacy`. Each input frame including its newline
is limited to 1 MiB. If the audit write fails, keep the original answer.
The extra warning alone is no reason to repeat a call.

主控可用上述四個查詢工具和九個[指令群組](command.md)。指南中的其他步驟
（如 `leader acquire`）請用 CLI。啟動的代理依角色取得工具。主機測試可用
`wefton mcp --mcp-surface legacy` 指定舊版工具清單。每筆輸入含換行上限為 1 MiB。
稽核寫入失敗時仍以原回覆為準，請勿只因附加警告而重試。
