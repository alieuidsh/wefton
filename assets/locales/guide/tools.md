# 核准或停用工具伺服器

- `wefton mcp --profile leader` — 透過標準輸入提供工具給主控。一般命令列操作略過。
- `wefton mcp-server list --project demo` — 查現有伺服器。避免重複提案。
- `wefton mcp-server propose --project demo --actor agent:agent_lead --name notes --purpose "Read notes" --transport stdio --command notes-server` — 只提議最小所需權限。不可自行核准。
- `wefton mcp-server decide proposal-1 --principal human:owner --deny --rationale "Scope too broad"` — 使用者依提案編號決定。勿核准不明工具。
- `wefton mcp-server replay --project demo --actor human:owner` — 完成中斷的決定。勿重提申請。
- `wefton mcp-server revoke proposal-1 --principal human:owner` — 撤銷核准。先確認使用者。

其他 `wefton guide` 主題 — [重用指示或變更角色](skills.md).
