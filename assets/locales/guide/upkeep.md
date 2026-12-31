# 維護安裝

只有本人能安裝更新，執行時用 `--actor` 指定自己的身分，例如 `human:you`。強制清理已退場的工作副本前，會把尚未 commit 的修改保存在專案的 `refs/wefton/kept/` 下。報告和稽核紀錄會列出名稱。

任何人都可以檢查更新。請使用者以本人身分在主機安裝。強制清理前先保留尚未 commit 的工作。若報告列出 refs/wefton/kept/ 下的參照，依提示建立分支即可取回。
- `wefton update --check` — 連線時檢查更新。離線時略過。
- `wefton maintenance --dry-run --project demo --actor human:you` — 預覽維護。避免強制變更。
- `wefton project set-main-branch main --project demo --actor human:you` — 更正記錄的主線。切換前先查儲存庫。
- `wefton index experiment --task-set tasks.json --out-json out.json --out-table out.md` — 以固定樣本比對搜尋效果。一般查詢略過。
- `wefton uninstall` — 預覽移除計畫。勿為修復任務而移除正常安裝。

其他 `wefton guide` 主題 — [備份與還原](backup.md), [閱讀大檔或檢查索引](index.md).
