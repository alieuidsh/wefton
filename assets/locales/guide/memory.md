# 記住專案資訊

- `wefton project memory list --project demo` — 新增前查共同決定。私人筆記勿用。
- `wefton project memory add "Run tests with pnpm test" --project demo` — 記錄長期慣例。勿存機密或即時狀態。
- `wefton project memory remove mem-001 --project demo` — 按編號刪除過時項目。先確認替代內容。
- `wefton context show --project demo --agent worker-1 --memory` — 查席位收到的內容。不能用來編輯。
- `wefton context set --project demo --agent worker-1 --context fresh` — 變更主機預設值。任務中途避免丟棄有用資訊。
- `wefton context clear --agent worker-1` — 清除不需要的預設值。勿用來刪專案記憶。

其他 `wefton guide` 主題 — [重用指示或變更角色](skills.md).
