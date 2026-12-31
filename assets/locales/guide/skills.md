# 重用指示或變更角色

- `wefton skill list --project demo` — 查核准資料夾。勿信任已變更的副本。
- `wefton skill route --project demo --task "summarize weekly usage" --top 3` — 預覽相關技能。此步驟不會授權。
- `wefton skill add ./skills/pdf-tables --project demo --actor human:you` — 核准已檢查檔案。勿用未審來源。
- `wefton skill remove pdf-tables --project demo --actor human:you` — 撤銷核准。來源檔案會保留。
- `wefton mod list --project demo` — 查使用中的角色。工具授權請另查。
- `wefton mod copy builtin ./mymod` — 建立新角色組。勿覆寫修改。
- `wefton mod check ./mymod` — 切換前驗證。另行審核內容。
- `wefton mod use ./mymod --project demo --actor human:you` — 選擇已驗證角色。勿在任務中途改政策。

其他 `wefton guide` 主題 — [核准或停用工具伺服器](tools.md).
