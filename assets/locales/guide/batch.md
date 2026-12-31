# 一次執行多個指令

已經知道接下來要跑的指令，就一次交給工具。交接時可把 leader acquire 和 agent ask 分行交給 batch 的標準輸入，檔名填 `-`。失敗就停。第一行建立的任務編號用 `@1.taskId` 代入。

在主機將以下兩行存為 ops.jsonl。cmd 是省略程式名稱的引數陣列。結果提供結束碼，需要輸出時請分開執行。

    {"cmd":["version"]}
    {"cmd":["guide","code"]}

- `wefton batch --file ops.jsonl --request-id audit-7` — 中斷時用原編號及相同檔案續跑。先查結果不明的步驟，勿巢狀執行。
- `wefton version` — 確認安裝版本。查專案狀態請用下一項。
- `wefton status` — 排程前確認是否就緒，勿輪詢。
- `wefton guide code` — 只讀搜尋頁。已熟悉語法時可略過。

其他 `wefton guide` 主題 — [指派任務](assign.md), [分派多項任務](dispatch.md).
