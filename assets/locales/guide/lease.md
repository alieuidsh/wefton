# 交接主控權

主控權限預設有效 15 分鐘。主控下指令或等待時，只替該專案續期。過期後須重新取得權限。`--agent` 可用席位名稱，`--actor` 請用回傳的 agentId。

- `wefton leader status --project demo` — 查持有人。勿從名稱推斷租約。
- `wefton leader acquire --agent agent_lead --project demo --actor agent:agent_lead --ttl 900` — 空缺時取得租約。勿與在任主控爭用。
- `wefton leader renew --agent agent_lead --project demo --actor agent:agent_lead --ttl 900` — 到期前續租。移交後勿用。
- `wefton leader transfer --to agent_next --project demo --actor agent:agent_lead` — 移交給議定的接任者。勿選未就緒的席位。
- `wefton leader release --project demo --actor agent:agent_lead` — 釋放不再需要的租約。勿讓工作無人照管。

其他 `wefton guide` 主題 — [指派任務](assign.md).
