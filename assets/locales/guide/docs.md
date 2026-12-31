# 搜尋文件

使用文件語言的三至六個關鍵字。若無段落能解答，直接查原檔。回合內可用 library find 經由通道查詢主機。請使用預設範圍，省略 `--limit` 和 `--byte-budget`。Linux 主機可直接用 search 或 library find。登錄與建立索引請在主機操作。沙盒內沒有內建搜尋工具、要跨專案或知識庫搜尋，或要查 Office 文件、PDF 和圖片時，請用 wefton。其他情況用自己的搜尋工具。
- `wefton library find "release approval rules"` — 讀最相關的段落。避免輸入完整問句。
- `wefton search "release approval" --source docs` — 跨可用文件查詢。已知檔案時可略過。
- `wefton library list --project demo` — 列出已登錄的來源。仍須確認索引時間。
- `wefton library status --project demo` — 重建前確認涵蓋範圍。程式碼請另查。
- `wefton library add --root docs --id manual --project demo` — 只登錄核准的資料一次。排除私人檔案。
- `wefton library index manual --project demo` — 更新變更的來源。先確認下載政策。
- `wefton library wiki status --project demo` — 查看整理過的筆記。沒有維基時略過。
- `wefton library remove manual --project demo` — 移除廢棄的知識庫。更新時勿用。

其他 `wefton guide` 主題 — [搜尋程式碼](code.md).
