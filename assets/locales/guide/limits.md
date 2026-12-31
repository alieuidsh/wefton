# 限制與私人檔案

- `wefton project limits show --project demo` — 先看政策。供應商餘額請另查。
- `wefton settings show --project demo` — 列出設定、目前值及修改權限。空間用量請另查。
- `wefton project limits spaces --project demo` — 比對空間使用量。配額不代表可用空間。
- `wefton project limits set runner.memory_floor_mb=1024 --project demo --actor human:you` — 經同意設定主機保留量。勿關閉保護。
- `wefton red-list list --actor human:you` — 使用者查本機排除清單。內建規則仍適用。
- `wefton red-list add "**/private/**" --project demo --actor human:you` — 在本機隱藏路徑。勿遮蔽整個儲存庫。
- `wefton red-list remove "**/private/**" --project demo --actor human:you` — 僅移除過期的自訂規則。這不會自動授權。
- `wefton settings set search.meaning on --actor human:you` — 由使用者或現任主控設定。開啟語意搜尋後，下次建立索引時會下載約 360 MB，未經同意不會下載。

其他 `wefton guide` 主題 — [缺少檔案或建置主機](access.md), [檢查 Windows 空間](windows.md), [必要檢查失敗](checks.md).
