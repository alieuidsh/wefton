# 檢查 Windows 空間

限 Windows 主機使用者。請使用實際空間編號。
- `wefton sandbox setup` — 初始化身分一次。正常運作時略過。
- `wefton sandbox probe --mode process-container` — 測試選用隔離模式。勿預設支援。
- `wefton sandbox prove` — 變更後驗證隔離。無須每次執行。
- `wefton sandbox space create --agent agent-7` — 建立新空間。勿重複建立。
- `wefton sandbox explain --agent agent-7 --agent-sid S-1-5-21-1 --env-sid S-1-5-21-2 --path C:/wefton/work` — 查存取權。此項不會修改權限。
- `wefton sandbox clear-grant grant-9f2` — 擁有者結束後才清除。勿清除有效授權。
- `wefton sandbox revoke --all` — 僅在停用整套環境時撤銷全部。單一空間勿用。

其他 `wefton guide` 主題 — [限制與私人檔案](limits.md).
