# 搜尋程式碼

回合內使用已掛載的索引。在主機將 WEFTON_PROJECT 設為專案編號。使用舊結果前請確認目前檔案。沙盒內沒有內建搜尋工具、要跨專案或知識庫搜尋，或要查 Office 文件、PDF 和圖片時，請用 wefton。其他情況用自己的搜尋工具。
- `wefton find symbol handle_login` — 找定義。找字串請用文字搜尋。
- `wefton find refs handle_login` — 找引用。只看呼叫請用下一項。
- `wefton find callers handle_login` — 找直接呼叫者。勿用來找資料引用。
- `wefton find callees handle_login` — 追蹤呼叫的函式。勿用來找上游。
- `wefton find impact handle_login` — 追溯間接呼叫。只看一處時可略過。
- `wefton find text "invalid login"` — 找完全相符的文字。勿用於模糊查詢。
- `wefton find related "login error"` — 依相關性排序。修改前請先核對。
- `wefton find files "src/*.rs"` — 依路徑篩選。勿用來查內容。

其他 `wefton guide` 主題 — [閱讀大檔或檢查索引](index.md), [搜尋文件](docs.md).
