# 實驗中的功能

[English](experimental.md)

這些功能已經在程式裡，也有測試，但剛裝好時還不能直接用，或實際使用的經驗還很少，之後可能會改。整個指令都還在實驗中的，`wefton help` 會標示「實驗中」。

| 功能 | 指令 | 需要什麼、要注意什麼 |
|---|---|---|
| 知識庫裡的圖片、聲音和影片 | `wefton library index` | 需要另外的模型檔，影片還需要 `ffmpeg` |
| 用模型讀掃描頁 | `wefton library index` | 須自備 PDFium 函式庫（本版本不隨附）；有提供時才用方案回合判讀，每次預設最多 20 回合，專案可調高，單次指令只能調低（[上限](library.zh-TW.md)） |
| Wiki | `wefton library wiki` | 把書庫來源整理成有引用的頁面，先用 `wiki status` 確認回合上限 |
| 最佳化 | `wefton optimize` | 初審統計不需任何檔案即可使用；成對測試尚未在本版本啟用（[做法](optimizer.md)） |
| 給 agent 用的工具伺服器（MCP） | `wefton mcp-server propose` | 人可以自行提案並核准同一個伺服器。代理的提案必須由他人裁決。伺服器必須是單一程式檔，不依賴家目錄裡的其他東西。還不支援用 `npx` 或 `uvx` 啟動的伺服器。只會向 Codex worker 提供為工具。祕密或專案，只能擇一：帶有 `--env` 的伺服器沒有專案存取權，有專案存取權的伺服器拿不到祕密，代理能改的程式就永遠不會帶著你的祕密執行。 |
| 其他支援 ACP 的程式 | `wefton runtime community add` | 第三方程式透過 Agent Client Protocol（ACP）收發任務和答覆，須自行查證程式來源（[做法](community-runtime.zh-TW.md)） |
