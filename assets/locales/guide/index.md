# 閱讀大檔或檢查索引

在 Linux 終端機可以直接用 search、relations 和 outline。主機上使用 index-status 前，請將 `WEFTON_AGENT_PROFILE` 設為 `leader` 或 `host`。回合內的角色由執行器提供。

- `wefton outline src/main.rs` — 超過千行時先挑範圍。小檔可略過。
- `wefton find outline src/main.rs` — 列索引中的符號。勿用於未存檔的修改。
- `wefton relations handle_login --kind callers --depth 2` — 追兩層呼叫。勿用來查文字。 若結果不完整，可將 next_cursor 傳給 `--cursor` 繼續查，並對照原始碼確認過期項目。
- `wefton index-status --repo demo` — 在主機查兩種索引，勿憑猜測重建。
- `wefton index status --repo demo` — 比對索引與目前版本。勿用來計算文件。
- `wefton index build --repo demo --repo-root .` — 在主機的儲存庫根目錄建立索引。已最新時略過。
- `wefton index verify --repo demo` — 發生錯誤後查完整性。無須每次查詢都做。
- `wefton index prune --repo demo` — 清掉舊版索引。復原中勿用。

其他 `wefton guide` 主題 — [搜尋程式碼](code.md).
